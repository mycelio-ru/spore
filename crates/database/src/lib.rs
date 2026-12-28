//! External SurrealDB sessions and native query parameters.

pub mod params;
mod retry;
pub use retry::ReadRetry;

use std::time::Duration;
use surrealdb::engine::any::Any;
use surrealdb::opt::auth::Database as DatabaseUser;
use surrealdb::types::{SerializationError, Table};
use surrealdb::{Error as SdkError, Surreal};
use thiserror::Error;
use tokio::time::timeout;

pub use surrealdb::{
    self,
    types::{Object, Value},
};

#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    pub open: Duration,
    pub request: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            open: Duration::from_secs(5),
            request: Duration::from_secs(30),
        }
    }
}

#[derive(Debug, Error)]
pub enum OpenError {
    #[error("database connection failed: {0}")]
    Connection(#[source] SdkError),
    #[error("database authentication failed")]
    Authentication(#[source] SdkError),
    #[error("database namespace/database selection failed: {0}")]
    Selection(#[source] SdkError),
    #[error("database session open timed out after {0:?}")]
    Timeout(Duration),
}

#[derive(Debug, Error)]
pub enum ConfirmationError {
    #[error("request timed out after {0:?}")]
    Timeout(Duration),
    #[error("{0}")]
    Transport(#[source] Box<SdkError>),
    #[error("could not decode the database reply: {0}")]
    InvalidResponse(#[source] Box<SdkError>),
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("database read failed")]
    ReadFailed,
    #[error("database read deadline exceeded")]
    ReadDeadline,
    #[error("database unavailable after {attempts} read attempts")]
    ReadUnavailable { attempts: u32 },
    #[error("database request failed: {0}")]
    Request(#[source] Box<SdkError>),
    #[error("database statement {index} failed: {source}")]
    Statement { index: usize, source: Box<SdkError> },
    #[error("could not convert database response for statement {index}: {reason}")]
    Conversion { index: usize, reason: String },
    #[error("database request was not confirmed; write outcome is unknown: {0}")]
    OutcomeUnknown(#[source] ConfirmationError),
    #[error("database table name must not be empty")]
    EmptyTable,
}

/// One selected namespace and database. Share this handle by reference or Arc.
pub struct Database {
    client: Surreal<Any>,
    timeouts: Timeouts,
    read_retry: ReadRetry,
}

impl Database {
    /// Borrow the selected session. Cloning the SDK client explicitly forks a session.
    pub fn client(&self) -> &Surreal<Any> {
        &self.client
    }

    pub fn with_client(&self, client: Surreal<Any>) -> Self {
        Self {
            client,
            timeouts: self.timeouts,
            read_retry: self.read_retry,
        }
    }

    pub async fn open(
        endpoint: &str,
        namespace: &str,
        database: &str,
        credentials: Option<(&str, &str)>,
        timeouts: Timeouts,
    ) -> Result<Self, OpenError> {
        let client = Self::init(timeouts);
        client
            .connect_to(endpoint, Some(namespace), Some(database), credentials, 0)
            .await?;
        Ok(client)
    }

    pub fn init(timeouts: Timeouts) -> Self {
        Self {
            client: Surreal::init(),
            read_retry: ReadRetry::default(),
            timeouts,
        }
    }

    pub async fn connect_to(
        &self,
        endpoint: impl surrealdb::engine::any::IntoEndpoint,
        namespace: Option<&str>,
        database: Option<&str>,
        credentials: Option<(&str, &str)>,
        capacity: usize,
    ) -> Result<(), OpenError> {
        let client = &self.client;
        let open = async {
            client
                .connect(endpoint)
                .with_capacity(capacity)
                .await
                .map_err(OpenError::Connection)?;
            if let Some((username, password)) = credentials {
                client
                    .signin(DatabaseUser {
                        namespace: namespace.unwrap_or("spore").into(),
                        database: database.unwrap_or("spore").into(),
                        username: username.into(),
                        password: password.into(),
                    })
                    .await
                    .map_err(|error| {
                        if error.is_connection() {
                            OpenError::Connection(error)
                        } else {
                            OpenError::Authentication(error)
                        }
                    })?;
            }
            match (namespace, database) {
                (Some(ns), Some(db)) => client.use_ns(ns).use_db(db).await,
                (Some(ns), None) => client.use_ns(ns).await,
                (None, Some(db)) => client.use_db(db).await,
                (None, None) => return Ok(()),
            }
            .map_err(|error| {
                if error.is_connection() {
                    OpenError::Connection(error)
                } else {
                    OpenError::Selection(error)
                }
            })?;
            Ok(())
        };
        timeout(self.timeouts.open, open)
            .await
            .map_err(|_| OpenError::Timeout(self.timeouts.open))?
    }

    pub fn with_read_retry(mut self, policy: ReadRetry) -> Self {
        self.read_retry = policy;
        self
    }

    /// Only for repeatable reads outside a transaction. The SDK restores this
    /// session on reconnect. Keep server diagnostics out of the caller's error.
    pub async fn read<'db, T, F: Future<Output = Result<T, Error>>>(
        &'db self,
        budget: Duration,
        mut read: impl FnMut(&'db Self) -> F,
    ) -> Result<T, Error> {
        self.read_retry
            .run(budget, || read(self))
            .await
            .map_err(|error| match error {
                Error::ReadDeadline | Error::ReadUnavailable { .. } => error,
                _ => Error::ReadFailed,
            })
    }

    /// Bound a single SDK request and preserve uncertainty when its reply is lost.
    pub async fn request<T>(
        &self,
        request: impl std::future::IntoFuture<Output = surrealdb::Result<T>>,
    ) -> Result<T, Error> {
        timeout(self.timeouts.request, request.into_future())
            .await
            .map_err(|_| Error::OutcomeUnknown(ConfirmationError::Timeout(self.timeouts.request)))?
            .map_err(|error| {
                if error.is_connection() {
                    Error::OutcomeUnknown(ConfirmationError::Transport(error.into()))
                } else if matches!(
                    error.serialization_details(),
                    Some(SerializationError::Deserialization)
                ) {
                    Error::OutcomeUnknown(ConfirmationError::InvalidResponse(error.into()))
                } else {
                    Error::Request(error.into())
                }
            })
    }

    /// One native value per statement. A query may contain arbitrary writes.
    pub async fn query(&self, sql: &str, params: Object) -> Result<Vec<Value>, Error> {
        let request = self.client.query(sql).bind(params);
        self.execute(request).await
    }

    pub async fn execute(
        &self,
        request: surrealdb::method::Query<'_, Any>,
    ) -> Result<Vec<Value>, Error> {
        let mut response = self.request(request).await?;
        if let Some((index, source)) = response
            .take_errors()
            .into_iter()
            .min_by_key(|(index, _)| *index)
        {
            return Err(Error::Statement {
                index,
                source: source.into(),
            });
        }
        (0..response.num_statements())
            .map(|index| {
                response
                    .take::<Value>(index)
                    .map_err(|error| Error::Conversion {
                        index,
                        reason: error.to_string(),
                    })
            })
            .collect()
    }

    /// Return the record, including the id and defaults assigned by the server.
    pub async fn create(&self, table: &str, content: Object) -> Result<Object, Error> {
        if table.trim().is_empty() {
            return Err(Error::EmptyTable);
        }
        let mut params = Object::with_capacity(2);
        params.insert("target", Table::new(table));
        params.insert("content", content);
        let mut results = self
            .query("CREATE ONLY $target CONTENT $content", params)
            .await?;
        match results.pop() {
            Some(Value::Object(record)) if results.is_empty() => Ok(record),
            _ => Err(Error::Conversion {
                index: 0,
                reason: "expected one created record".into(),
            }),
        }
    }
}

/// Open an authenticated SDK session for callers which use SDK methods directly.
pub async fn connect(
    endpoint: &str,
    namespace: &str,
    database: &str,
    username: &str,
    password: &str,
) -> surrealdb::Result<Surreal<Any>> {
    Database::open(
        endpoint,
        namespace,
        database,
        Some((username, password)),
        Timeouts::default(),
    )
    .await
    .map(|db| db.client)
    .map_err(|error| match error {
        OpenError::Connection(e) | OpenError::Authentication(e) | OpenError::Selection(e) => e,
        OpenError::Timeout(_) => SdkError::connection(error.to_string(), None),
    })
}
