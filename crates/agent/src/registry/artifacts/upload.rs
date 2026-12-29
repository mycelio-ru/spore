use super::{Attachment, File, Version, error, retention};
use crate::registry::errors::AgentError;
use crate::registry::{Agent, events::RegisteredTask, store::Store};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    collections::BTreeMap,
    rc::Rc,
    sync::{Arc, atomic::AtomicU8},
};

#[derive(Serialize, Deserialize)]
pub(in crate::registry) struct Upload {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub bytes: Arc<Vec<u8>>,
}

impl Upload {
    // Bind retries to the ordered payload, excluding locally assigned IDs.
    pub fn digest(files: &[Self]) -> Option<[u8; 32]> {
        if files.is_empty() {
            return None;
        }
        let mut hash = Sha256::new();
        for f in files {
            for field in [
                f.name.as_bytes(),
                f.mime_type.as_bytes(),
                f.bytes.as_slice(),
            ] {
                hash.update((field.len() as u64).to_be_bytes());
                hash.update(field);
            }
        }
        Some(hash.finalize().into())
    }

    pub fn capture(task: &RegisteredTask) -> Vec<Self> {
        task.input_artifacts
            .borrow()
            .iter()
            .filter_map(|a| {
                let file = &a.version.file;
                Some(Self {
                    id: file.id.clone(),
                    name: file.name.clone(),
                    mime_type: file.mime_type.clone(),
                    bytes: file.inline.clone()?,
                })
            })
            .collect()
    }
}

impl Store {
    pub(in crate::registry) fn attach_uploads(
        &self,
        task: &RegisteredTask,
        owner: &Agent,
        files: Vec<Upload>,
    ) -> Result<(), AgentError> {
        if files.is_empty() {
            return Ok(());
        }
        // Private inputs use the owner's quota but never enter the context's version index.
        let source = super::Record::Context(Rc::new(crate::Context {
            id: task.task.context_id.clone(),
            owner_id: task.task.owner_id.clone(),
            initiator: task.task.initiator.clone(),
            concurrency: task.concurrency,
        }));
        let mut versions = BTreeMap::new();
        let mut inputs = Vec::with_capacity(files.len());
        let mut left = task.limits().max_artifact_bytes as usize;
        for f in files {
            let size = f.bytes.len();
            left = left
                .checked_sub(size)
                .ok_or_else(|| error("STORAGE_LIMIT"))?;
            {
                let mut state = owner.artifacts.state.lock().unwrap();
                if state.used + size as u64 > u64::from(owner.limits.max_storage_bytes) {
                    return Err(error("STORAGE_LIMIT"));
                }
                state.used += size as u64;
            }
            let number = versions.entry(f.name.clone()).or_insert(0);
            let file = File {
                id: f.id,
                name: f.name,
                mime_type: f.mime_type,
                metadata: serde_json::json!({}),
                size,
                checksum: format!("{:x}", Sha256::digest(&*f.bytes)),
                storage: owner.artifacts.clone(),
                inline: Some(f.bytes),
                state: AtomicU8::new(retention::LIVE),
            };
            inputs.push(Attachment::new(Rc::new(Version {
                source: source.clone(),
                sequence: 0,
                pinned: Cell::new(false),
                data: Arc::new(super::VersionData {
                    owner: task.task.owner_id.clone(),
                    context: task.task.context_id.clone(),
                    task_id: Some(task.task.id.clone()),
                    number: *number,
                    created_at: task.task.created_at,
                    file: Arc::new(file),
                }),
            })));
            *number += 1;
        }
        task.input_artifacts.replace(inputs);
        Ok(())
    }
}

impl Drop for File {
    fn drop(&mut self) {
        if self.inline.is_some() {
            self.storage.state.lock().unwrap().used -= self.size as u64;
        }
    }
}
