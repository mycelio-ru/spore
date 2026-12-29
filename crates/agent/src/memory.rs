pub mod config;
mod errors;
use crate::Result;
use ::access::Access;
use config::{Declaration, Recall, Scope};
use database::{Database, Error, Object, Timeouts};
pub use errors::MemoryError;
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::Mutex;

mod embedding;
pub use embedding::{Embedding, Search};
mod entries;
mod recall;
pub use recall::{Note, Pick};
mod relations;
mod scratch;
mod snapshot;
pub use entries::{Area, Change, Selection};
pub use relations::{Neighbors, RelationChange};
pub use scratch::{Attachment, Scratch};

pub struct Registry {
    pub embedding: Option<embedding::Embedding>,
    pub resources: Arc<BTreeMap<String, Declaration>>,
    db: Arc<Database>,
    snapshots: tokio::sync::RwLock<()>,
    extractions: std::sync::Mutex<BTreeMap<(String, String), tokio::sync::oneshot::Sender<()>>>,
    writers: std::sync::Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
}

impl Registry {
    pub async fn open(
        resources: Arc<BTreeMap<String, Declaration>>,
        embedding: Option<Embedding>,
        db: Option<&Arc<Database>>,
    ) -> Result<Option<Arc<Self>>> {
        if resources.is_empty() {
            return Ok(None);
        }
        let db = db.ok_or(crate::Error::MemoryDatabase)?;
        let mut params = Object::new();
        params.insert(
            "resources",
            serde_json::json!(
                resources
                    .iter()
                    .map(|(id, item)| serde_json::json!({"key":id, "limits":item.quotas()}))
                    .collect::<Vec<_>>()
            ),
        );
        db.query(
            "BEGIN TRANSACTION;
             FOR $item IN $resources {
                 LET $rid = type::record('memory', $item.key);
                 LET $row = SELECT state, limits FROM ONLY $rid FOR UPDATE;
                 IF $row = NONE {
                     CREATE $rid SET state = 'active', limits = $item.limits, created_at = time::now();
                 } ELSE IF $row.state != 'active' {
                     THROW 'Memory is not active';
                 } ELSE IF $row.limits != $item.limits {
                     UPDATE $rid SET limits = $item.limits RETURN NONE;
                 };
             };
             COMMIT TRANSACTION;",
            params,
        )
        .await
        .map_err(|source| crate::Error::RegisterMemory(Box::new(source)))?;
        Ok(Some(Arc::new(Self {
            embedding,
            resources,
            snapshots: Default::default(),
            extractions: Default::default(),
            writers: Default::default(),
            db: db.clone(),
        })))
    }

    async fn writer(&self, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = self
            .writers
            .lock()
            .unwrap()
            .entry(id.to_owned())
            .or_default()
            .clone();
        lock.lock_owned().await
    }

    pub fn extraction_cancelled(
        &self,
        resource: &str,
        task: &str,
    ) -> tokio::sync::oneshot::Receiver<()> {
        let (cancel, stopped) = tokio::sync::oneshot::channel();
        let mut running = self.extractions.lock().unwrap();
        running.retain(|_, signal| !signal.is_closed());
        running.insert((resource.to_owned(), task.to_owned()), cancel);
        stopped
    }

    pub async fn forget_user(
        &self,
        resource: &str,
        subject: &str,
        policy: &Access,
    ) -> Result<(), MemoryError> {
        // A concurrent clone could otherwise commit a copy after the deletion selected its entries.
        let _copies = self.snapshots.write().await;
        let _guard = self.writer(resource).await;
        let name = format!("memory:{resource}");
        if !self.resources.contains_key(resource)
            || !policy.check(&name, "manage", true)
            || !policy.check(&name, "delete", true)
        {
            return Err(MemoryError::Denied);
        }
        let mut params = Object::new();
        params.insert("resource", resource.to_owned());
        params.insert("subject", subject.to_owned());
        params.insert("initiator", format!("principal:{subject}"));
        let rows = self
            .write(include_str!("../asset/memory/forget_user.surql"), params)
            .await?;
        let mut running = self.extractions.lock().unwrap();
        for row in rows {
            if let database::Value::Array(tasks) = row {
                for task in tasks {
                    if let database::Value::String(id) = task
                        && let Some(stop) = running.remove(&(resource.to_owned(), id))
                    {
                        let _ = stop.send(());
                    }
                }
            }
        }
        Ok(())
    }

    pub async fn cleanup(&self) {
        for id in self.resources.keys() {
            let _guard = self.writer(id).await;
            let mut params = Object::new();
            params.insert("resource", id.clone());
            if let Err(error) = self
                .write(
                    "BEGIN TRANSACTION;
                 LET $root = type::record('memory', $resource);
                 LET $row = SELECT state FROM ONLY $root FOR UPDATE;
                 IF $row.state = 'active' {
                     FOR $entry IN fn::memory_due($root, NONE, NONE) {
                         fn::memory_forget($entry);
                     };
                 };
                 COMMIT TRANSACTION;",
                    params,
                )
                .await
            {
                tracing::warn!(error = %error, "Memory cleanup failed");
            }
        }
    }

    pub async fn active(&self, id: &str) -> Result<bool, MemoryError> {
        let mut params = Object::new();
        params.insert("key", id.to_owned());
        self.read(
            "RETURN type::record('memory', $key).state = 'active'",
            params,
        )
        .await
    }

    async fn read<T: serde::de::DeserializeOwned>(
        &self,
        sql: &str,
        params: Object,
    ) -> Result<T, MemoryError> {
        let mut reply = self
            .db
            .read(Timeouts::default().request, |db| {
                db.query(sql, params.clone())
            })
            .await
            .map_err(|error| match error {
                Error::ReadDeadline => MemoryError::Timeout,
                Error::ReadUnavailable { .. } => MemoryError::Unavailable,
                _ => MemoryError::Read,
            })?;
        reply
            .pop()
            .and_then(|v| serde_json::from_value(v.into_json_value()).ok())
            .ok_or(MemoryError::Read)
    }

    async fn write(&self, sql: &str, params: Object) -> Result<Vec<database::Value>, MemoryError> {
        self.db
            .query(sql, params)
            .await
            .map_err(|error| match error {
                Error::OutcomeUnknown(_) | Error::Conversion { .. } => MemoryError::OutcomeUnknown,
                _ => MemoryError::Write,
            })
    }
}

pub struct View {
    pub scratch: Option<Arc<Scratch>>,
    pub revision: u64,
    pub scope: Scope,
    pub subject: String,
    pub policy: Access,
    pub writable: bool,
    pub recall: Recall,
    pub max_entries: usize,
    pub max_tokens: usize,
}

impl View {
    pub fn kind(&self) -> &'static str {
        if self.scratch.is_some() {
            return "local";
        }
        match self.scope {
            Scope::Shared => "shared",
            Scope::Agent => "agent",
            Scope::User => "user",
        }
    }
}
