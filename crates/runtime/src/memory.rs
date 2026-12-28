use crate::{
    access::Access,
    config::{
        Config,
        memory::{Binding, Declaration, Recall, Scope},
    },
    error::SporeError,
};
use anyhow::{Context, Result};
use database::{Database, Error, Object, Timeouts};
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::Mutex;

mod embedding;
pub(crate) use embedding::Search;
mod entries;
mod recall;
pub(crate) use recall::{Note, Pick};
mod relations;
mod scratch;
mod snapshot;
pub(crate) use entries::{Area, Change, Selection};
pub(crate) use relations::{Neighbors, RelationChange};
pub(crate) use scratch::{Attachment, Scratch};

pub(crate) struct Registry {
    pub embedding: Option<embedding::Embedding>,
    pub resources: Arc<BTreeMap<String, Declaration>>,
    db: Arc<Database>,
    snapshots: tokio::sync::RwLock<()>,
    extractions: std::sync::Mutex<BTreeMap<(String, String), tokio::sync::oneshot::Sender<()>>>,
    writers: std::sync::Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
}

impl Registry {
    pub async fn open(
        config: &Config,
        db: Option<&Arc<Database>>,
        models: &crate::models::ModelRegistry,
    ) -> Result<Option<Arc<Self>>> {
        if config.memories.is_empty() {
            return Ok(None);
        }
        let db = db.context("[[memory]] requires [runtime.database]")?;
        let mut params = Object::new();
        params.insert(
            "resources",
            serde_json::json!(
                config
                    .memories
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
        .context("register configured memory")?;
        Ok(Some(Arc::new(Self {
            embedding: config
                .embedding_model
                .as_deref()
                .map(|id| embedding::Embedding::new(id, models))
                .transpose()?,
            resources: config.memories.clone(),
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

    pub(crate) fn extraction_cancelled(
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

    pub(crate) async fn forget_user(
        &self,
        resource: &str,
        subject: &str,
        policy: &Access,
    ) -> Result<(), SporeError> {
        // A concurrent clone could otherwise commit a copy after the deletion selected its entries.
        let _copies = self.snapshots.write().await;
        let _guard = self.writer(resource).await;
        let name = format!("memory:{resource}");
        if !self.resources.contains_key(resource)
            || !policy.check(&name, "manage", true)
            || !policy.check(&name, "delete", true)
        {
            return Err(crate::access::denied());
        }
        let mut params = Object::new();
        params.insert("resource", resource.to_owned());
        params.insert("subject", subject.to_owned());
        params.insert("initiator", format!("principal:{subject}"));
        let rows = self
            .write(include_str!("memory/forget_user.surql"), params)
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

    pub(crate) async fn cleanup(&self) {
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
                tracing::warn!(code = %error.code, "Memory cleanup failed");
            }
        }
    }

    pub async fn active(&self, id: &str) -> Result<bool, SporeError> {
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
    ) -> Result<T, SporeError> {
        let mut reply = self
            .db
            .read(Timeouts::default().request, |db| {
                db.query(sql, params.clone())
            })
            .await
            .map_err(|error| {
                failure(match error {
                    Error::ReadDeadline => "DATABASE_TIMEOUT",
                    Error::ReadUnavailable { .. } => "DATABASE_UNAVAILABLE",
                    _ => "DATABASE_READ_FAILED",
                })
            })?;
        reply
            .pop()
            .and_then(|v| serde_json::from_value(v.into_json_value()).ok())
            .ok_or_else(|| failure("DATABASE_READ_FAILED"))
    }

    async fn write(&self, sql: &str, params: Object) -> Result<Vec<database::Value>, SporeError> {
        self.db.query(sql, params).await.map_err(|error| {
            failure(match error {
                Error::OutcomeUnknown(_) | Error::Conversion { .. } => "DATABASE_OUTCOME_UNKNOWN",
                _ => "DATABASE_WRITE_FAILED",
            })
        })
    }
}

fn failure(code: &'static str) -> SporeError {
    SporeError::new("SporeError", code, "database", "Memory operation failed")
}

#[derive(serde::Deserialize)]
pub(crate) struct TaskBindings {
    pub revision: u64,
    pub bindings: Vec<Binding>,
    target: Option<String>,
    delegated: Vec<Binding>,
}

pub(crate) struct View {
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

impl TaskBindings {
    pub fn resolve(
        &self,
        agents: &crate::agents::Registry,
        caller: &Access,
        owner: &str,
        key: &str,
    ) -> Option<View> {
        let saved = self.bindings.iter().find(|b| b.id == key)?;
        let mut policy = caller.clone();
        let mut writable = true;
        let mut recall = saved.recall;
        let (mut max_entries, mut max_tokens) = (usize::MAX, usize::MAX);
        let mut agent_scope = None;
        let mut check = |id: &str, bindings: &[Binding]| {
            let agent = agents.authorized(caller, id, "view").ok()?;
            for list in [bindings, agent.memory.as_ref()] {
                let binding = list
                    .iter()
                    .find(|b| b.id == key && b.scope == saved.scope)?;
                writable &= binding.writable();
                recall = recall.min(binding.recall);
                if let Some(cap) = binding.max_entries {
                    max_entries = max_entries.min(cap.get() as usize);
                }
                if let Some(cap) = binding.max_tokens {
                    max_tokens = max_tokens.min(cap.get() as usize);
                }
            }
            if saved.scope == Scope::Agent {
                // A fork reads its source agent's scope. Independent agents cannot share it.
                let crate::access::AgentAuthority::Configured(source) = &agent.authority else {
                    return None;
                };
                if agent_scope.get_or_insert_with(|| source.clone()) != source {
                    return None;
                }
            }
            policy = agent.tools.access(&policy);
            Some(())
        };
        check(owner, &self.bindings)?;
        if let Some(target) = &self.target {
            check(target, &self.delegated)?;
        }
        let subject = match saved.scope {
            Scope::Shared => String::new(),
            Scope::User => caller.initiator().strip_prefix("principal:")?.to_owned(),
            Scope::Agent => agent_scope?,
        };
        Some(View {
            scratch: None,
            revision: self.revision,
            scope: saved.scope,
            subject,
            policy,
            writable,
            recall,
            max_entries,
            max_tokens,
        })
    }
}
