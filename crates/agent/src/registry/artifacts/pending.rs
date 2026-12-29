//! A named volume may outlive the writer. Only files reserved by this database are cleanup candidates.
use super::{Prepared, Registry, Storage};
use crate::Result;
use crate::{
    registry::errors::AgentError,
    registry::{
        persistence::queries,
        store::{Record, valid_id},
    },
};
use database::{Database, Object, Value};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, sync::Arc};

impl Storage {
    pub(super) async fn stage(
        &self,
        db: &Database,
        owner: &str,
        volume: &str,
        ready: &[Prepared],
    ) -> Result<(), AgentError> {
        let files: Vec<_> = ready
            .iter()
            .map(|p| {
                let f = &p.file;
                json!({"id":f.id,"path":self.path(&f.id),"size":f.size,"checksum":f.checksum})
            })
            .collect();
        let mut params = Object::new();
        params.insert("owner", owner.to_owned());
        params.insert("volume", volume.to_owned());
        params.insert("files", serde_json::Value::Array(files));
        const RESERVE: &str = "BEGIN TRANSACTION;
            FOR $f IN $files {
                CREATE type::record('agent_artifact_pending',$f.id) SET owner=type::record('agent',$owner),
                    volume=$volume, path=$f.path, size=$f.size, checksum=$f.checksum, phase='writing' RETURN NONE;
            };
            COMMIT TRANSACTION;";
        db.query(RESERVE, params).await.map_err(|e| {
            let code = match e {
                database::Error::OutcomeUnknown(_) | database::Error::Conversion { .. } => {
                    "DATABASE_OUTCOME_UNKNOWN"
                }
                _ => "DATABASE_WRITE_FAILED",
            };
            AgentError::new(
                crate::registry::errors::Kind::Agent,
                code,
                "database",
                "Artifact reservation failed",
            )
        })?;
        Ok(())
    }
}

pub(super) async fn acknowledge(db: &Database, ids: Vec<&str>) -> Result<()> {
    let mut params = Object::new();
    params.insert("ids", json!(ids));
    db.query("FOR $id IN $ids {
        DELETE type::record('agent_artifact_pending',$id) WHERE phase IN ['published','discarding'] RETURN NONE;
    }",params).await?;
    Ok(())
}

#[derive(Deserialize)]
struct Reservation {
    fid: String,
    owner_id: String,
    temporary: bool,
    volume: String,
    path: String,
    size: u64,
    checksum: String,
    phase: String,
}

impl Reservation {
    async fn discard(&self, db: &Database, storage: &Storage) -> Result<bool> {
        let mut params = Object::new();
        params.insert("fid", self.fid.clone());
        params.insert("owner", self.owner_id.clone());
        params.insert("volume", self.volume.clone());
        params.insert("path", self.path.clone());
        params.insert("size", self.size as i64);
        params.insert("checksum", self.checksum.clone());
        // Publishing and claiming the file must contend for the same record, including delayed commits.
        const CLAIM: &str = "LET $intent = type::record('agent_artifact_pending',$fid);
            UPDATE $intent SET phase='discarding' WHERE phase='writing' RETURN NONE;
            RETURN $intent.phase='discarding' AND $intent.owner=type::record('agent',$owner)
                AND $intent.path=$path AND $intent.volume=$volume AND $intent.size=$size AND $intent.checksum=$checksum
                AND array::len(SELECT id FROM agent_artifact_version WHERE id=type::record('agent_artifact_version',$fid)
                    OR file_id=$fid OR (content_ref.volume=$volume AND content_ref.path=$path) LIMIT 1)=0";
        let result = db.query(CLAIM, params).await?;
        if result.last() != Some(&Value::Bool(true)) {
            return Ok(false);
        }
        let volume = storage
            .state
            .lock()
            .unwrap()
            .volume
            .clone()
            .ok_or(crate::Error::ArtifactVolume)?;
        let path = self.path.clone();
        let size = self.size;
        let checksum = self.checksum.clone();
        tokio::task::spawn_blocking(move || {
            match volume.read_range(&path, 0, Some(size + 1)) {
                Err(e) if super::catalog::missing(&e) => return Ok(true),
                Err(e) => return Err(e.into()),
                Ok(bytes)
                    if bytes.len() as u64 == size
                        && format!("{:x}", Sha256::digest(&bytes)) == checksum =>
                {
                    volume.remove_file(&path)?
                }
                Ok(_) => return Ok(false),
            }
            Ok(true)
        })
        .await?
    }
}

impl Registry {
    pub(in crate::registry) async fn reconcile_artifacts(&self, db: &Database) -> Result<()> {
        let pending: Vec<Reservation> = queries::select(
            db,
            "SELECT record::id(id) AS fid, record::id(owner) AS owner_id, owner.kind = 'temporary' AS temporary,
            volume,path,size,checksum,phase FROM agent_artifact_pending",
            Object::new(),
        )
        .await?;
        let mut done = Vec::new();
        let mut changed = BTreeSet::new();
        for row in &pending {
            if !valid_id(&row.fid) || row.size > u64::from(u32::MAX) {
                continue;
            }
            // A fork can share its parent's volume without surviving the restart.
            let Some(storage) = self
                .agents
                .iter()
                .filter(|(id, _)| **id == row.owner_id || row.temporary)
                .map(|(_, a)| &a.artifacts)
                .find(|s| {
                    s.volume_id.as_ref() == Some(&row.volume) && s.path(&row.fid) == row.path
                })
            else {
                continue;
            };
            let indexed = self
                .store
                .borrow()
                .artifacts
                .values()
                .flatten()
                .find(|v| v.file.id == row.fid)
                .cloned();
            if row.phase == "published" {
                if !self.store.borrow().catalogs.contains_key(&row.owner_id) {
                    continue;
                }
                if let Some(v) = indexed {
                    if !(v.owner == row.owner_id
                        && v.file.size as u64 == row.size
                        && v.file.checksum == row.checksum)
                    {
                        return Err(crate::Error::ArtifactIndex);
                    };
                } else {
                    self.repair_catalog(db, row, storage).await?;
                    changed.insert(&row.owner_id);
                }
            } else {
                if indexed.as_ref().is_some_and(|v| {
                    row.phase != "discarding"
                        || v.owner != row.owner_id
                        || v.file.size as u64 != row.size
                        || v.file.checksum != row.checksum
                }) {
                    tracing::warn!(file_id=%row.fid,"Retained conflicting artifact reservation");
                    continue;
                }
                // A second interruption after unlink must still leave a readable volume index.
                if let Some(v) = &indexed {
                    v.file.state.store(
                        super::retention::DELETING,
                        std::sync::atomic::Ordering::Release,
                    );
                    self.store.borrow().save_artifacts(&row.owner_id)?;
                }
                if !row.discard(db, storage).await? {
                    if let Some(v) = indexed {
                        v.file
                            .state
                            .store(super::retention::LIVE, std::sync::atomic::Ordering::Release);
                        changed.insert(&row.owner_id);
                    }
                    tracing::warn!(file_id=%row.fid,"Retained conflicting artifact reservation");
                    continue;
                }
                if let Some(v) = indexed {
                    self.store
                        .borrow_mut()
                        .artifacts
                        .get_mut(&v.context)
                        .unwrap()
                        .retain(|item| item.file.id != row.fid);
                    storage.state.lock().unwrap().used -= row.size;
                    changed.insert(&row.owner_id);
                }
            }
            done.push(row.fid.as_str());
        }
        for owner in changed {
            self.store.borrow().save_artifacts(owner)?;
        }
        if !done.is_empty() {
            acknowledge(db, done).await?;
        }
        Ok(())
    }

    async fn repair_catalog(
        &self,
        db: &Database,
        row: &Reservation,
        storage: &Arc<Storage>,
    ) -> Result<()> {
        let mut params = Object::new();
        params.insert("fid", row.fid.clone());
        params.insert("owner", row.owner_id.clone());
        params.insert("checksum", row.checksum.clone());
        params.insert("size", row.size as i64);
        const VERSION: &str = "SELECT file_id AS id, artifact.context.initiator AS subject, artifact.context.concurrency AS mode,
                record::id(artifact.context) AS context, record::id(artifact.context.owner) AS owner,
                IF task != NONE { record::id(task) } AS task_id,
                artifact.name AS name, version AS number, time::millis(created_at) AS at,
                sequence, size, mime_type AS mime, metadata, checksum, content_ref AS location, pinned
             FROM type::record('agent_artifact_version',$fid)
             WHERE file_id=$fid AND checksum=$checksum AND size=$size AND artifact.last_version >= version
                AND artifact.context.owner=type::record('agent',$owner)
                AND (task=NONE OR !record::exists(task) OR (task.context=artifact.context AND task.owner=artifact.context.owner
                     AND task.initiator=artifact.context.initiator))";
        let saved: Vec<serde_json::Value> = queries::select(db, VERSION, params).await?;
        let saved = saved.first().ok_or(crate::Error::CommittedArtifact)?;
        let subject = saved["subject"]
            .as_str()
            .ok_or(crate::Error::ArtifactInitiator)?;
        let who = self.store.borrow().restore_subject(subject)?;
        let version = storage
            .input_version(&who, saved, u32::MAX)
            .ok_or(crate::Error::CommittedVersion)?;
        if !((1..=1 << 53).contains(&version.sequence)
            && (version.number as u64) < (1 << 53)
            && version.number < usize::MAX - 1
            && version.task_id.as_deref().is_none_or(valid_id)
            && !version.file.name.is_empty()
            && version.file.metadata.is_object())
        {
            return Err(crate::Error::ArtifactMetadata);
        };
        let key = (version.context.clone(), version.file.name.clone());
        // A later catalog may already have recorded deletion before the acknowledgement arrived.
        let advanced = self
            .store
            .borrow()
            .artifact_numbers
            .get(&key)
            .is_some_and(|n| *n > version.number);
        if advanced
            && storage
                .state
                .lock()
                .unwrap()
                .volume
                .as_ref()
                .ok_or(crate::Error::ArtifactVolume)?
                .open_read(&row.path)
                .is_err_and(|e| super::catalog::missing(&e))
        {
            return Ok(());
        }
        version.file.clone().read_async().await?;
        version.pinned.set(saved["pinned"] == true);
        let mut store = self.store.borrow_mut();
        let Record::Context(c) = &version.source else {
            unreachable!()
        };
        if let Some(existing) = store.records.get(&c.id) {
            if !(matches!(existing,Record::Context(d) if d.owner_id==c.owner_id && d.initiator==who && d.concurrency==c.concurrency))
            {
                return Err(crate::Error::ArtifactContext);
            };
        } else {
            store.insert_context(c.id.clone(), &c.owner_id, &who, c.concurrency);
        }
        let next = store.artifact_numbers.entry(key).or_default();
        *next = (*next).max(version.number + 1);
        store.artifact_sequence = store.artifact_sequence.max(version.sequence);
        let list = store.artifacts.entry(c.id.clone()).or_default();
        if !(!list.iter().any(|v| {
            v.sequence == version.sequence
                || (v.file.name == version.file.name && v.number == version.number)
        })) {
            return Err(crate::Error::ArtifactConflict);
        };
        list.push(version);
        list.sort_by_key(|v| v.sequence);
        storage.account(row.size as usize)
    }
}

impl Storage {
    pub(in crate::registry) fn account(&self, size: usize) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        state.used = state
            .used
            .checked_add(size as u64)
            .ok_or(crate::Error::QuotaOverflow)?;
        Ok(())
    }
}
