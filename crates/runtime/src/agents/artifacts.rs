pub(crate) mod api;
mod catalog;
mod pending;
mod upload;
pub(super) use upload::Upload;
mod retention;
mod tool;
use super::{Registry, events::now, store::Record};
use crate::error::SporeError;
pub(super) use catalog::Catalog;
pub(crate) use retention::Retention;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::sync::atomic::AtomicU8;
use std::{
    rc::Rc,
    sync::{Arc, Mutex},
};
use volume::Volume;

#[derive(Default)]
pub(crate) struct Storage {
    state: Mutex<State>,
    pub(super) policy: Retention,
    directory: Option<String>,
    pub(super) volume_id: Option<String>,
    publication: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct State {
    volume: Option<Arc<Volume>>,
    temporary: Option<tempfile::TempDir>,
    used: u64,
}

#[derive(Clone)]
pub(crate) struct Version {
    pub source: Record,
    pub(super) sequence: u64,
    pub pinned: Cell<bool>,
    pub data: Arc<VersionData>,
}

// Sharing a handle must not count as an active file read during retention.
pub(crate) struct VersionData {
    pub owner: String,
    pub context: String,
    pub task_id: Option<String>,
    pub number: usize,
    pub created_at: u64,
    pub file: Arc<File>,
}

impl VersionData {
    pub(crate) fn reference(&self) -> Value {
        json!({"owner": self.owner, "context": self.context, "name": self.file.name,
            "version": self.number, "id": self.file.id})
    }
}

impl std::ops::Deref for Version {
    type Target = VersionData;
    fn deref(&self) -> &VersionData {
        &self.data
    }
}

pub(crate) struct Attachment {
    pub version: Rc<Version>,
    // Hold the same deletion guard as a reader, from registration to terminal status.
    _file: Arc<File>,
}

impl Attachment {
    pub fn new(version: Rc<Version>) -> Self {
        Self {
            _file: version.file.clone(),
            version,
        }
    }
}

pub(crate) struct File {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub metadata: Value,
    pub size: usize,
    pub checksum: String,
    storage: Arc<Storage>,
    pub(super) inline: Option<Arc<Vec<u8>>>,
    state: AtomicU8,
}

#[derive(Clone)]
pub(crate) enum Content {
    Bytes(Arc<Vec<u8>>),
    File(String, Arc<Volume>, String),
    Restore(Arc<File>),
}

#[derive(Clone)]
pub(crate) struct Input {
    pub name: String,
    pub mime_type: String,
    pub metadata: Value,
    pub content: Content,
}

pub(crate) fn valid_label(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control)
}

impl Input {
    pub(super) fn text(name: String, text: String) -> Self {
        Self {
            name,
            mime_type: "text/plain".into(),
            metadata: json!({}),
            content: Content::Bytes(Arc::new(text.into_bytes())),
        }
    }
}

impl Record {
    pub(crate) fn context_id(&self) -> &str {
        match self {
            Self::Context(c) => &c.id,
            Self::Task(t) => &t.task.context_id,
        }
    }
}

pub(crate) fn error(code: &'static str) -> SporeError {
    SporeError::new("AgentError", code, "agent", code)
}

impl Storage {
    pub(super) fn path(&self, id: &str) -> String {
        format!("{}/{id}", self.directory.as_deref().unwrap_or("artifacts"))
    }
}

impl File {
    pub(crate) async fn read_async(self: Arc<Self>) -> Result<Vec<u8>, SporeError> {
        tokio::task::spawn_blocking(move || self.read())
            .await
            .map_err(|_| error("ARTIFACT_READ_FAILED"))?
    }

    pub fn read(&self) -> Result<Vec<u8>, SporeError> {
        if let Some(bytes) = &self.inline {
            return Ok((**bytes).clone());
        }
        let volume = self
            .storage
            .state
            .lock()
            .unwrap()
            .volume
            .clone()
            .expect("published volume");
        let bytes = volume
            .read_range(&self.storage.path(&self.id), 0, Some(self.size as u64 + 1))
            .map_err(|_| error("ARTIFACT_READ_FAILED"))?;
        if bytes.len() != self.size || format!("{:x}", Sha256::digest(&bytes)) != self.checksum {
            return Err(error("ARTIFACT_CORRUPT"));
        }
        Ok(bytes)
    }
}

impl Storage {
    pub(super) fn new(volume: Option<Arc<Volume>>, policy: Retention) -> Self {
        Self {
            state: Mutex::new(State {
                volume,
                ..Default::default()
            }),
            policy,
            ..Default::default()
        }
    }

    pub(super) fn input_version(
        self: &Arc<Self>,
        initiator: &str,
        saved: &Value,
        max: u32,
    ) -> Option<Rc<Version>> {
        let id = saved["id"].as_str()?;
        let size = usize::try_from(saved["size"].as_u64()?).ok()?;
        let context = saved["context"].as_str()?;
        if !super::store::valid_id(id)
            || !super::store::valid_id(context)
            || size > max as usize
            || self.volume_id.as_deref()? != saved["location"]["volume"].as_str()?
            || self.path(id) != saved["location"]["path"].as_str()?
        {
            return None;
        }
        let owner = saved["owner"].as_str()?;
        let source = Record::Context(Rc::new(agent::Context {
            id: context.into(),
            owner_id: owner.into(),
            initiator: initiator.into(),
            concurrency: serde_json::from_value(saved["mode"].clone()).ok()?,
        }));
        let file = Arc::new(File {
            id: id.into(),
            name: saved["name"].as_str()?.into(),
            mime_type: saved["mime"].as_str()?.into(),
            metadata: saved["metadata"].clone(),
            size,
            checksum: saved["checksum"].as_str()?.into(),
            storage: self.clone(),
            inline: None,
            state: AtomicU8::new(retention::LIVE),
        });
        Some(Rc::new(Version {
            source,
            sequence: saved["sequence"].as_u64()?,
            pinned: Cell::new(false),
            data: Arc::new(VersionData {
                owner: owner.into(),
                context: context.into(),
                task_id: saved["task_id"].as_str().map(str::to_owned),
                number: usize::try_from(saved["number"].as_u64()?).ok()?,
                created_at: saved["at"].as_u64()?,
                file,
            }),
        }))
    }

    fn prepare(
        self: &Arc<Self>,
        items: Vec<Input>,
        max: u32,
        limit: u32,
    ) -> Result<Vec<Prepared>, SporeError> {
        let mut size = 0u64;
        let mut ready = Vec::with_capacity(items.len());
        for item in items {
            let bytes = match item.content {
                Content::Bytes(bytes) => bytes,
                Content::File(_, volume, path) => Arc::new(
                    volume
                        .read_range(&path, 0, Some(u64::from(max.min(limit)) + 1))
                        .map_err(|_| error("ARTIFACT_READ_FAILED"))?,
                ),
                Content::Restore(file) => Arc::new(file.read()?),
            };
            size += bytes.len() as u64;
            if bytes.len() > max as usize || size > u64::from(limit) {
                return Err(error("STORAGE_LIMIT"));
            }
            let file = Arc::new(File {
                id: uuid::Uuid::new_v4().to_string(),
                name: item.name,
                mime_type: item.mime_type,
                metadata: item.metadata,
                size: bytes.len(),
                checksum: format!("{:x}", Sha256::digest(&*bytes)),
                storage: self.clone(),
                inline: None,
                state: AtomicU8::new(retention::LIVE),
            });
            ready.push(Prepared { file, bytes });
        }
        Ok(ready)
    }

    fn write(&self, ready: Vec<Prepared>, limit: u32) -> Result<Pending, SporeError> {
        let size = ready.iter().map(|p| p.file.size as u64).sum::<u64>();
        // Release the storage lock before rolling back a partially written batch.
        let mut pending = Pending(Vec::new());
        let mut state = self.state.lock().unwrap();
        if state.used + size > u64::from(limit) {
            return Err(error("STORAGE_LIMIT"));
        }
        let failed = |_| error("ARTIFACT_WRITE_FAILED");
        if state.volume.is_none() {
            let dir = tempfile::tempdir().map_err(|_| error("ARTIFACT_WRITE_FAILED"))?;
            state.volume = Some(Arc::new(Volume::open(dir.path(), false).map_err(failed)?));
            state.temporary = Some(dir);
        }
        let volume = state.volume.clone().unwrap();
        for Prepared { file, bytes } in ready {
            volume.write(&self.path(&file.id), &bytes).map_err(failed)?;
            state.used += bytes.len() as u64;
            pending.0.push(file);
        }
        drop(state);
        for file in &pending.0 {
            file.read()?;
        }
        Ok(pending)
    }
}

struct Prepared {
    file: Arc<File>,
    bytes: Arc<Vec<u8>>,
}

struct Pending(Vec<Arc<File>>);

impl Drop for Pending {
    fn drop(&mut self) {
        for file in &self.0 {
            if let Err(e) = file.remove() {
                tracing::warn!(code = %e.code, "Failed to clean up unpublished artifact");
            }
        }
    }
}

impl Registry {
    pub(crate) async fn publish_artifacts(
        &self,
        source: Record,
        items: Vec<Input>,
    ) -> Result<Vec<Rc<Version>>, SporeError> {
        self.publish_with_reply(source, items, None).await
    }

    pub(super) async fn publish_with_reply(
        &self,
        source: Record,
        items: Vec<Input>,
        reply: Option<&Value>,
    ) -> Result<Vec<Rc<Version>>, SporeError> {
        let (owner_id, task) = match &source {
            Record::Context(c) => (&c.owner_id, None),
            Record::Task(t) => (&t.task.owner_id, Some(t)),
        };
        let owner = self.live(owner_id)?;
        let storage = owner.artifacts.clone();
        let policy = storage.policy;
        if items.is_empty() {
            return Ok(vec![]);
        }
        let limit = owner.limits.max_storage_bytes;
        let max = task.map_or(owner.limits, |t| t.limits()).max_artifact_bytes;
        let items_count = items.len();
        let check = || {
            if let Some(t) = task {
                if t.outcome().is_some() {
                    return Err(error("TASK_CLOSED"));
                }
                self.store.borrow().check_event_space(t, items_count)?;
            }
            Ok(())
        };
        check()?;
        self.store.borrow().check_artifact_source(&source)?;
        let restored = matches!(items.first().map(|i| &i.content), Some(Content::Restore(_)));
        let cid = source.context_id();
        let binding = self
            .store
            .borrow()
            .database_contexts
            .get(cid)
            .map(|c| c.subject.clone());
        let db = self.system_database.as_deref().zip(binding);
        let pending_db = db
            .as_ref()
            .and_then(|(db, _)| storage.volume_id.as_ref().map(|volume| (*db, volume)));
        let limit_error = |e: SporeError| match task {
            Some(t) if e.code == "STORAGE_LIMIT" => {
                self.store.borrow().fail_limit(t, "STORAGE_LIMIT")
            }
            _ => e,
        };
        let ready = tokio::task::spawn_blocking(move || owner.artifacts.prepare(items, max, limit))
            .await
            .map_err(|_| error("ARTIFACT_WRITE_FAILED"))?
            .map_err(limit_error)?;
        self.live(owner_id)?;
        check()?;
        if let Some((db, volume)) = pending_db {
            storage.stage(db, owner_id, volume, &ready).await?;
        }
        let destination = storage.clone();
        let written = tokio::task::spawn_blocking(move || destination.write(ready, limit))
            .await
            .map_err(|_| error("ARTIFACT_WRITE_FAILED"))?;
        let _publication = storage.publication.lock().await;
        self.live(owner_id)?;
        check()?;
        let mut pending = written.map_err(limit_error)?;
        let mut counters = if let Some((db, subject)) = &db {
            let names = pending.0.iter().map(|f| f.name.as_str()).collect();
            self.artifact_counters(db, cid, owner_id, subject, names)
                .await?
        } else {
            Default::default()
        };
        self.live(owner_id)?;
        check()?;
        let action = if restored { "restored" } else { "created" };
        let mut published = Vec::with_capacity(items_count);
        {
            let mut store = self.store.borrow_mut();
            for file in &pending.0 {
                let next = counters.entry(file.name.clone()).or_insert_with(|| {
                    store
                        .artifact_numbers
                        .get(&(cid.to_owned(), file.name.clone()))
                        .copied()
                        .unwrap_or_default()
                });
                let number = *next;
                *next += 1;
                store.artifact_sequence += 1;
                published.push(Rc::new(Version {
                    source: source.clone(),
                    data: Arc::new(VersionData {
                        owner: owner_id.clone(),
                        context: cid.into(),
                        task_id: task.map(|t| t.task.id.clone()),
                        number,
                        created_at: now(),
                        file: file.clone(),
                    }),
                    sequence: store.artifact_sequence,
                    pinned: Cell::new(false),
                }));
            }
        }
        let durable = db.is_some();
        let mut acknowledge = self.store.borrow().catalogs.contains_key(owner_id);
        if let Some((db, subject)) = db {
            // Cancellation or a lost confirmation must never unlink a committed file.
            let files = std::mem::take(&mut pending.0);
            if let Err(e) = self
                .persist_artifacts(db, subject, &storage, &published, task, action, reply)
                .await
            {
                if e.code != "DATABASE_OUTCOME_UNKNOWN" {
                    pending.0 = files;
                }
                return Err(e);
            }
        }
        {
            let mut store = self.store.borrow_mut();
            let mut previous = Vec::new();
            for (name, next) in counters {
                let key = (cid.to_owned(), name);
                let old = store.artifact_numbers.insert(key.clone(), next);
                previous.push((key, old));
            }
            store
                .artifacts
                .entry(cid.into())
                .or_default()
                .extend(published.iter().cloned());
            if let Err(e) = store.save_artifacts(owner_id) {
                if durable {
                    acknowledge = false;
                    tracing::error!(code=%e.code, "Cannot mirror committed artifact catalog");
                } else {
                    for (key, old) in previous {
                        if let Some(n) = old {
                            store.artifact_numbers.insert(key, n);
                        } else {
                            store.artifact_numbers.remove(&key);
                        }
                    }
                    if let Some(versions) = store.artifacts.get_mut(cid) {
                        versions.truncate(versions.len() - items_count);
                    }
                    return Err(e);
                }
            }
            pending.0.clear();
            if !durable {
                for v in &published {
                    v.record(action);
                }
            }
        }
        if let Some((db, _)) = pending_db
            && acknowledge
        {
            let ids = published.iter().map(|v| v.file.id.as_str()).collect();
            if pending::acknowledge(db, ids).await.is_err() {
                tracing::warn!("Artifact index confirmation deferred to restart");
            }
        }
        if policy.max_count.is_some() || policy.max_versions.is_some() {
            self.clean_artifacts(Some(owner_id)).await;
        }
        Ok(published)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abandoned_batch_releases_files_and_quota() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let volume = Arc::new(Volume::open(dir.path(), false)?);
        let storage = Arc::new(Storage::new(Some(volume.clone()), Retention::default()));
        let write = || {
            storage.write(
                storage
                    .prepare(vec![Input::text("answer".into(), "data".into())], 4, 4)
                    .unwrap(),
                4,
            )
        };
        let pending = write().unwrap();
        assert_eq!(volume.list()?.len(), 1);
        assert!(write().is_err());
        drop(pending);
        assert!(volume.list()?.is_empty());
        assert!(write().is_ok());
        Ok(())
    }

    #[test]
    fn external_names_are_not_paths_and_replaced_bytes_are_rejected() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let volume = Arc::new(Volume::open(dir.path(), false)?);
        let storage = Arc::new(Storage::new(Some(volume.clone()), Retention::default()));
        let files = storage
            .write(
                storage
                    .prepare(vec![Input::text("../private".into(), "data".into())], 4, 4)
                    .unwrap(),
                4,
            )
            .unwrap();
        let file = &files.0[0];
        assert_eq!(file.read().unwrap(), b"data");
        assert_eq!(volume.list()?, [storage.path(&file.id)]);
        volume.write(&storage.path(&file.id), b"fake")?;
        assert_eq!(file.read().unwrap_err().code, "ARTIFACT_CORRUPT");
        Ok(())
    }
}
