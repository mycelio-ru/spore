use super::*;
use crate::Result;
use crate::registry::store::{Store, valid_id};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::Ordering,
};

pub(in crate::registry) struct Catalog {
    volume: Arc<Volume>,
    path: String,
}

impl Storage {
    pub(in crate::registry) fn catalog(&mut self, owner: &str) -> Catalog {
        self.directory = Some(format!("artifacts/{:x}", Sha256::digest(owner.as_bytes())));
        Catalog {
            volume: self
                .state
                .get_mut()
                .unwrap()
                .volume
                .clone()
                .expect("configured volume"),
            path: self.path("index.json"),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Index {
    format: u32,
    owner: String,
    contexts: Vec<(String, Dialog)>,
}

#[derive(Serialize, Deserialize)]
struct Dialog {
    initiator: String,
    concurrency: crate::Concurrency,
    next: BTreeMap<String, usize>,
    versions: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    id: String,
    task_id: Option<String>,
    number: usize,
    sequence: u64,
    created_at: u64,
    pinned: bool,
    deleting: bool,
    name: String,
    mime_type: String,
    // Decode metadata separately to preserve the nesting limit of the JS codec.
    metadata: String,
    size: u32,
    checksum: String,
}

impl Store {
    // The catalog loads before the task journal. Reconnect surviving tasks before serving readers or running retention.
    pub(in crate::registry) fn link_task_artifacts(&mut self) -> Result<()> {
        for version in self.artifacts.values_mut().flatten() {
            let Some(id) = &version.task_id else { continue };
            let Some(Record::Task(task)) = self.records.get(id) else {
                continue;
            };
            if matches!(&version.source, Record::Task(t) if Rc::ptr_eq(t,task)) {
                continue;
            }
            if !(matches!(&version.source, Record::Context(c)
                if c.id == task.task.context_id && c.owner_id == task.task.owner_id
                    && c.initiator == task.task.initiator))
            {
                return Err(crate::Error::ArtifactTask);
            };
            // An input may already hold this version. Keep its file guard shared.
            Rc::make_mut(version).source = Record::Task(task.clone());
        }
        Ok(())
    }

    pub(super) fn check_artifact_source(&self, source: &Record) -> Result<(), AgentError> {
        let Record::Context(c) = &self.records[source.context_id()] else {
            unreachable!()
        };
        if self.catalogs.contains_key(&c.owner_id) {
            self.stable_subject(&c.initiator)
                .ok_or_else(|| error("ARTIFACT_INITIATOR_UNSUPPORTED"))?;
        }
        Ok(())
    }

    pub(super) fn save_artifacts(&self, owner: &str) -> Result<(), AgentError> {
        let Some(catalog) = self.catalogs.get(owner) else {
            return Ok(());
        };
        let mut index = Index {
            format: 1,
            owner: owner.into(),
            contexts: Vec::new(),
        };
        for id in self.context_ids(owner) {
            // Keep counters for empty names as well so deleted numbers never get reused.
            let next: BTreeMap<_, _> = self
                .artifact_numbers
                .range((id.clone(), String::new())..)
                .take_while(|((context, _), _)| context == id)
                .map(|((_, name), n)| (name.clone(), *n))
                .collect();
            if next.is_empty() {
                continue;
            }
            let Record::Context(c) = &self.records[id] else {
                unreachable!()
            };
            let mut dialog = Dialog {
                initiator: self
                    .stable_subject(&c.initiator)
                    .ok_or_else(|| error("ARTIFACT_INITIATOR_UNSUPPORTED"))?
                    .into(),
                concurrency: c.concurrency,
                next,
                versions: Vec::new(),
            };
            for v in self.artifacts.get(id).into_iter().flatten() {
                let f = &v.file;
                let state = f.state.load(Ordering::Acquire);
                if state == retention::DELETED {
                    continue;
                }
                dialog.versions.push(Entry {
                    id: f.id.clone(),
                    task_id: v.task_id.clone(),
                    number: v.number,
                    sequence: v.sequence,
                    created_at: v.created_at,
                    pinned: v.pinned.get(),
                    deleting: state == retention::DELETING,
                    name: f.name.clone(),
                    mime_type: f.mime_type.clone(),
                    metadata: f.metadata.to_string(),
                    size: f.size as u32,
                    checksum: f.checksum.clone(),
                });
            }
            index.contexts.push((id.clone(), dialog));
        }
        let bytes = serde_json::to_vec(&index).map_err(|_| error("ARTIFACT_INDEX_FAILED"))?;
        catalog
            .volume
            .write(&catalog.path, &bytes)
            .map_err(|_| error("ARTIFACT_INDEX_FAILED"))
    }
}

pub(super) fn missing(e: &volume::Error) -> bool {
    e.io_kind() == Some(std::io::ErrorKind::NotFound)
}

impl Registry {
    pub(in crate::registry) fn restore_artifacts(&self) -> Result<()> {
        let mut store = self.store.borrow_mut();
        for (owner, agent) in self.agents.iter() {
            let Some(catalog) = store.catalogs.get(owner) else {
                continue;
            };
            let bytes = match catalog.volume.read(&catalog.path) {
                Ok(bytes) => bytes,
                Err(e) if missing(&e) => {
                    let dir = catalog.path.strip_suffix("index.json").unwrap();
                    if catalog.volume.list()?.iter().any(|p| p.starts_with(dir)) {
                        return Err(crate::Error::MissingIndex(format!(
                            "missing artifact index for '{owner}'"
                        )));
                    }
                    store.save_artifacts(owner)?;
                    continue;
                }
                Err(e) => {
                    return Err(crate::Error::ReadIndex(owner.to_string(), e));
                }
            };
            let index: Index = serde_json::from_slice(&bytes).map_err(|source| {
                crate::Error::DecodeArtifact(
                    format!("decode artifact index for '{owner}'"),
                    Box::new(source),
                )
            })?;
            if !(index.format == 1 && index.owner == *owner) {
                return Err(crate::Error::ArtifactIndexInvalid(format!(
                    "invalid artifact index for '{owner}'"
                )));
            }
            let interrupted = index
                .contexts
                .iter()
                .any(|(_, c)| c.versions.iter().any(|v| v.deleting));
            index
                .install(&mut store, &agent.artifacts)
                .map_err(|source| {
                    crate::Error::RestoreArtifact(
                        format!("restore artifact index for '{owner}'"),
                        Box::new(source),
                    )
                })?;
            if interrupted {
                store.save_artifacts(owner)?;
            }
        }
        Ok(())
    }
}

impl Index {
    fn install(self, store: &mut Store, storage: &Arc<Storage>) -> Result<()> {
        let volume = store.catalogs[&self.owner].volume.clone();
        let mut used = 0u64;
        let mut ids = BTreeSet::new();
        let mut sequences = BTreeSet::new();
        for (id, dialog) in self.contexts {
            if !(valid_id(&id) && !store.records.contains_key(&id)) {
                return Err(crate::Error::InvalidContext);
            }
            let initiator = store.restore_subject(&dialog.initiator)?;
            let context =
                store.insert_context(id.clone(), &self.owner, &initiator, dialog.concurrency);
            let mut last = BTreeMap::new();
            let mut sequence = 0;
            for entry in dialog.versions {
                let metadata: Value = serde_json::from_str(&entry.metadata)?;
                if !(valid_id(&entry.id)
                    && ids.insert(entry.id.clone())
                    && entry.task_id.as_deref().is_none_or(valid_id)
                    && metadata.is_object()
                    && !entry.name.is_empty()
                    && entry.sequence > sequence
                    && entry.sequence <= (1 << 53)
                    && sequences.insert(entry.sequence)
                    && dialog
                        .next
                        .get(&entry.name)
                        .is_some_and(|next| entry.number < *next)
                    && last
                        .insert(entry.name.clone(), entry.number)
                        .is_none_or(|n| n < entry.number))
                {
                    return Err(crate::Error::ArtifactVersion);
                };
                sequence = entry.sequence;
                store.artifact_sequence = store.artifact_sequence.max(sequence);
                let path = storage.path(&entry.id);
                let source = match volume.open_read(&path) {
                    Err(e) if entry.deleting && missing(&e) => continue,
                    result => result?,
                };
                if source.metadata()?.len() != u64::from(entry.size) {
                    return Err(crate::Error::ArtifactSize);
                }
                let file = Arc::new(File {
                    id: entry.id,
                    name: entry.name,
                    mime_type: entry.mime_type,
                    metadata,
                    size: entry.size as usize,
                    checksum: entry.checksum,
                    storage: storage.clone(),
                    inline: None,
                    state: AtomicU8::new(retention::LIVE),
                });
                file.read()?;
                used = used
                    .checked_add(u64::from(entry.size))
                    .ok_or(crate::Error::QuotaOverflow)?;
                store
                    .artifacts
                    .entry(id.clone())
                    .or_default()
                    .push(Rc::new(Version {
                        source: Record::Context(context.clone()),
                        sequence,
                        pinned: Cell::new(entry.pinned),
                        data: Arc::new(VersionData {
                            owner: context.owner_id.clone(),
                            context: id.clone(),
                            task_id: entry.task_id,
                            number: entry.number,
                            created_at: entry.created_at,
                            file,
                        }),
                    }));
            }
            for (name, next) in dialog.next {
                if !(next > 0 && (next as u64) <= (1 << 53) && next < usize::MAX) {
                    return Err(crate::Error::VersionCounter);
                }
                store.artifact_numbers.insert((id.clone(), name), next);
            }
        }
        storage.state.lock().unwrap().used = used;
        Ok(())
    }
}
