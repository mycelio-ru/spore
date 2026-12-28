use crate::config::DatabaseConfig;
use anyhow::{Context, Result, ensure};
use database::{Object, Value, params};
use std::{
    cell::OnceCell,
    rc::Rc,
    sync::{Arc, mpsc},
};
use tokio::sync::mpsc as channel;
use volume::Volume;

#[derive(Clone)]
pub(crate) enum Backend {
    Volume(Arc<Volume>),
    Database(Rc<Session>),
}

#[derive(Clone)]
pub(in crate::agents) struct Storage {
    pub(super) backend: Backend,
    pub(super) prefix: String,
}

struct Query {
    sql: &'static str,
    params: Object,
    reply: mpsc::Sender<Result<Vec<Value>, database::Error>>,
}

pub(crate) struct Session {
    id: String,
    settings: DatabaseConfig,
    worker: OnceCell<channel::UnboundedSender<Query>>,
}

impl Session {
    pub(in crate::agents) fn new(id: &str, settings: &DatabaseConfig) -> Self {
        Self {
            id: id.into(),
            settings: settings.clone(),
            worker: OnceCell::new(),
        }
    }

    // Synchronous task transitions need a confirmed write even on a single-threaded host.
    // The session and its I/O driver must stay independent of the waiting JS thread.
    fn start(&self) -> Result<channel::UnboundedSender<Query>> {
        let (sender, mut rx) = channel::unbounded_channel::<Query>();
        let (ready, opened) = mpsc::channel();
        let id = self.id.clone();
        let settings = self.settings.clone();
        std::thread::Builder::new()
            .name("spore-journal".into())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                runtime.block_on(async move {
                    let Ok(db) = crate::databases::open(&id, &settings, None).await else {
                        return;
                    };
                    if ready.send(()).is_err() {
                        return;
                    }
                    while let Some(q) = rx.recv().await {
                        let _ = q.reply.send(db.query(q.sql, q.params).await);
                    }
                });
            })?;
        opened
            .recv()
            .with_context(|| format!("open recovery database session '{}'", self.id))?;
        Ok(sender)
    }

    fn query(&self, sql: &'static str, params: Object) -> Result<Vec<Value>> {
        if self.worker.get().is_none() {
            let _ = self.worker.set(self.start()?);
        }
        let (reply, result) = mpsc::channel();
        self.worker
            .get()
            .unwrap()
            .send(Query { sql, params, reply })
            .map_err(|_| anyhow::anyhow!("recovery database worker stopped"))?;
        // Never include a server response or a checkpoint payload in a diagnostic.
        result
            .recv()?
            .map_err(|_| anyhow::anyhow!("recovery database '{}' request failed", self.id))
    }
}

impl Storage {
    pub(super) fn path(&self, id: &str) -> String {
        format!("{}{id}.json", self.prefix)
    }

    pub(super) fn ids(&self) -> Result<Vec<String>> {
        let paths = match &self.backend {
            Backend::Volume(volume) => volume
                .list()?
                .into_iter()
                .filter(|path| path.starts_with(&self.prefix))
                .collect::<Vec<_>>(),
            Backend::Database(db) => {
                let mut params = Object::new();
                params.insert("scope", self.prefix.clone());
                let mut reply = db.query(
                    "DEFINE TABLE IF NOT EXISTS spore_agent_checkpoint SCHEMALESS PERMISSIONS NONE;
                     SELECT VALUE record::id(id) FROM spore_agent_checkpoint
                     WHERE string::starts_with(record::id(id), $scope)",
                    params,
                )?;
                let Some(Value::Array(rows)) = reply.pop() else {
                    anyhow::bail!("invalid recovery database response");
                };
                rows.into_vec()
                    .into_iter()
                    .map(|row| match row {
                        Value::String(path) => Ok(path),
                        _ => anyhow::bail!("invalid recovery key"),
                    })
                    .collect::<Result<_>>()?
            }
        };
        paths
            .into_iter()
            .map(|path| {
                let id = path
                    .strip_prefix(&self.prefix)
                    .and_then(|p| p.strip_suffix(".json"))
                    .filter(|id| super::valid_id(id))
                    .context("invalid recovery path")?;
                Ok(id.to_owned())
            })
            .collect()
    }

    pub(super) fn entries(
        &self,
        ids: Option<&[String]>,
    ) -> Result<Box<dyn Iterator<Item = Result<(String, Vec<u8>)>> + '_>> {
        if ids.is_some_and(<[_]>::is_empty) {
            return Ok(Box::new(std::iter::empty()));
        }
        let paths = ids.map(|ids| ids.iter().map(|id| self.path(id)).collect::<Vec<_>>());
        match &self.backend {
            Backend::Volume(volume) => {
                let paths = match paths {
                    Some(paths) => paths,
                    None => volume
                        .list()?
                        .into_iter()
                        .filter(|p| p.starts_with(&self.prefix))
                        .collect(),
                };
                Ok(Box::new(
                    paths
                        .into_iter()
                        .map(|path| volume.read(&path).map(|bytes| (path, bytes))),
                ))
            }
            Backend::Database(db) => {
                let mut params = Object::new();
                let sql = if let Some(paths) = paths {
                    params.insert("paths", serde_json::json!(paths));
                    "SELECT record::id(id) AS rid, payload FROM $paths.map(|$key| type::record('spore_agent_checkpoint', $key))"
                } else {
                    params.insert("scope", self.prefix.clone());
                    "DEFINE TABLE IF NOT EXISTS spore_agent_checkpoint SCHEMALESS PERMISSIONS NONE;
                     SELECT record::id(id) AS rid, payload FROM spore_agent_checkpoint
                     WHERE string::starts_with(record::id(id), $scope)"
                };
                let mut reply = db.query(sql, params)?;
                let Some(Value::Array(rows)) = reply.pop() else {
                    anyhow::bail!("invalid recovery database response");
                };
                ensure!(
                    ids.is_none_or(|ids| rows.len() == ids.len()),
                    "recovery checkpoint disappeared"
                );
                Ok(Box::new(rows.into_vec().into_iter().map(|row| {
                    let Value::Object(row) = row else {
                        anyhow::bail!("invalid recovery record")
                    };
                    let (Some(Value::String(key)), Some(Value::Bytes(payload))) =
                        (row.get("rid"), row.get("payload"))
                    else {
                        anyhow::bail!("invalid recovery fields")
                    };
                    Ok((key.clone(), payload.to_vec()))
                })))
            }
        }
    }

    pub(super) fn write(&self, path: &str, bytes: Vec<u8>) -> Result<()> {
        match &self.backend {
            Backend::Volume(volume) => {
                volume.write(path, &bytes)?;
            }
            Backend::Database(db) => {
                let mut params = Object::new();
                params.insert("rid", path.to_owned());
                params.insert("payload", params::owned_bytes(bytes));
                let reply = db.query(
                    "UPSERT ONLY type::record('spore_agent_checkpoint', $rid)
                     CONTENT {payload: $payload}
                     RETURN record::id(id) AS rid, payload = $payload AS confirmed",
                    params,
                )?;
                ensure!(
                    matches!(reply.as_slice(), [Value::Object(row)]
                    if matches!(row.get("rid"),Some(Value::String(id)) if id == path)
                        && row.get("confirmed") == Some(&Value::Bool(true))),
                    "unconfirmed recovery write"
                );
            }
        }
        Ok(())
    }

    pub(super) fn remove(&self, path: &str) -> Result<()> {
        match &self.backend {
            Backend::Volume(volume) => {
                if let Err(error) = volume.remove_file(path)
                    && !error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                {
                    return Err(error);
                }
            }
            Backend::Database(db) => {
                let mut params = Object::new();
                params.insert("rid", path.to_owned());
                let reply = db.query(
                    "DELETE type::record('spore_agent_checkpoint', $rid);
                     SELECT VALUE id FROM type::record('spore_agent_checkpoint', $rid)",
                    params,
                )?;
                ensure!(
                    matches!(reply.as_slice(),[_,Value::Array(rows)] if rows.is_empty()),
                    "unconfirmed recovery deletion"
                );
            }
        }
        Ok(())
    }
}
