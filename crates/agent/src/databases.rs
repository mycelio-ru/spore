mod migrations;

use crate::Result;
pub fn parse_endpoint(raw: &str) -> Result<Url> {
    let (scheme, address) = raw.split_once("://").ok_or(crate::Error::Endpoint)?;
    let endpoint = Url::parse(raw).map_err(|_| crate::Error::Endpoint)?;
    if !(matches!(endpoint.scheme(), "ws" | "wss" | "http" | "https")
        && scheme.eq_ignore_ascii_case(endpoint.scheme())
        && endpoint.has_host()
        && !address.starts_with('/')
        && !raw.contains('\\'))
    {
        return Err(crate::Error::Endpoint);
    };
    if !(endpoint.username().is_empty() && endpoint.password().is_none()) {
        return Err(crate::Error::EndpointCredentials);
    }
    Ok(endpoint)
}

use database::{Database, ReadRetry, Timeouts};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};
use url::Url;

#[derive(Clone)]
pub struct DatabaseConfig {
    pub namespace: String,
    pub database: String,
    pub mode: DatabaseMode,
    pub retry: ReadRetry,
}

#[derive(Clone)]
pub enum DatabaseMode {
    External {
        endpoint: Url,
        auth: Option<DatabaseAuth>,
    },
    Embedded {
        path: PathBuf,
    },
}

#[derive(Clone)]
pub struct DatabaseAuth {
    pub username: String,
    pub password: String,
}

pub struct OpenMetrics {
    pub total: prometheus::IntCounterVec,
    pub duration: prometheus::Histogram,
}

pub type Databases = Arc<BTreeMap<String, Arc<Database>>>;

pub async fn open_system(settings: &DatabaseConfig) -> Result<Database> {
    let db = open("runtime.database", settings, None).await?;
    migrations::apply(&db)
        .await
        .map_err(|error| crate::Error::MigrationFailed(Box::new(error)))?;
    Ok(db)
}

pub async fn load<'a>(
    config: &BTreeMap<String, DatabaseConfig>,
    metrics: impl Fn(&str) -> Option<&'a OpenMetrics>,
) -> Result<Databases> {
    let mut connections = BTreeMap::new();
    for (id, settings) in config {
        let db = open(id, settings, metrics(id)).await?;
        connections.insert(id.clone(), Arc::new(db));
    }
    Ok(Arc::new(connections))
}

pub async fn open(
    id: &str,
    settings: &DatabaseConfig,
    open: Option<&OpenMetrics>,
) -> Result<Database> {
    let DatabaseMode::External { endpoint, auth } = &settings.mode else {
        return Err(crate::Error::Embedded(format!(
            "database '{id}': embedded engine is unavailable in this build"
        )));
    };
    let _timer = open.map(|o| o.duration.start_timer());
    let db = Database::open(
        endpoint.as_str(),
        &settings.namespace,
        &settings.database,
        auth.as_ref()
            .map(|auth| (auth.username.as_str(), auth.password.as_str())),
        Timeouts::default(),
    )
    .await;
    if let Some(open) = open {
        use database::OpenError;
        let result = match &db {
            Ok(_) => "ok",
            Err(OpenError::Timeout(_)) => "timeout",
            Err(OpenError::Authentication(_)) => "authentication_error",
            Err(OpenError::Selection(_)) => "selection_error",
            Err(OpenError::Connection(_)) => "connection_error",
        };
        open.total.with_label_values(&[result]).inc();
    }
    // The SDK chain can contain the endpoint and server response.
    db.map(|db| db.with_read_retry(settings.retry))
        .map_err(|error| {
            use database::OpenError;
            let reason = match error {
                OpenError::Timeout(_) => "connection timed out",
                OpenError::Connection(_) => "connection failed",
                OpenError::Authentication(_) => "authentication failed",
                OpenError::Selection(_) => "namespace/database selection failed",
            };
            if id == "runtime.database" {
                crate::Error::SystemConnection(reason)
            } else {
                crate::Error::DatabaseOpen(id.into(), reason)
            }
        })
}
