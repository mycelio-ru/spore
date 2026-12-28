use super::{File, Record, Registry, Version, error, now};
use crate::error::SporeError;
use serde_json::json;
use std::{
    collections::BTreeMap,
    rc::Rc,
    sync::{Arc, atomic::Ordering},
};

#[derive(Default, Clone, Copy, PartialEq)]
pub(crate) struct Retention {
    pub max_versions: Option<usize>,
    pub max_count: Option<usize>,
    pub ttl_ms: Option<u64>,
}

pub(super) const LIVE: u8 = 0;
pub(super) const DELETING: u8 = 1;
pub(super) const DELETED: u8 = 2;

impl Version {
    pub(crate) fn available(&self) -> bool {
        self.file.state.load(Ordering::Acquire) == LIVE
    }

    pub(crate) fn check(&self) -> Result<(), SporeError> {
        match self.file.state.load(Ordering::Acquire) {
            LIVE => Ok(()),
            DELETING => Err(error("ARTIFACT_IN_USE")),
            _ => Err(error("ARTIFACT_DELETED")),
        }
    }

    pub(super) fn owner(&self) -> &str {
        match &self.source {
            Record::Task(t) => &t.task.owner_id,
            Record::Context(c) => &c.owner_id,
        }
    }

    fn in_use(&self) -> bool {
        // Readers, restores and task inputs each hold a file reference.
        Arc::strong_count(&self.file) > 1
            || matches!(&self.source,Record::Task(t) if t.outcome().is_none())
    }

    pub(in crate::agents) fn event_data(&self, action: &str) -> serde_json::Value {
        json!({"action":action,"id":self.file.id,"name":self.file.name,
            "version":self.number,"size":self.file.size,"mimeType":self.file.mime_type})
    }

    pub(super) fn record(&self, action: &str) {
        if let Record::Task(t) = &self.source
            && t.outcome().is_none()
        {
            t.record("artifact", self.event_data(action));
        }
    }

    pub(crate) fn set_pin(&self, registry: &Registry, value: bool) -> Result<(), SporeError> {
        self.check()?;
        if self.pinned.get() == value {
            return Ok(());
        }
        if let Record::Task(t) = &self.source
            && t.outcome().is_none()
        {
            registry.store.borrow().check_event_space(t, 1)?;
        }
        self.pinned.set(value);
        if let Err(e) = registry.store.borrow().save_artifacts(self.owner()) {
            self.pinned.set(!value);
            return Err(e);
        }
        self.record(if value { "pinned" } else { "unpinned" });
        Ok(())
    }
}

impl File {
    pub(super) fn remove(&self) -> Result<(), SporeError> {
        let mut state = self.storage.state.lock().unwrap();
        let volume = state.volume.as_ref().expect("published volume");
        if volume.remove_file(&self.storage.path(&self.id)).is_err() {
            return Err(error("ARTIFACT_DELETE_FAILED"));
        }
        state.used -= self.size as u64;
        Ok(())
    }
}

impl Registry {
    pub(super) async fn pin_version(
        &self,
        caller: &crate::access::Access,
        v: &Rc<Version>,
        value: bool,
    ) -> Result<(), SporeError> {
        let storage = &v.file.storage;
        let _lock = storage.publication.lock().await;
        v.check()?;
        let _guard = v.file.clone();
        self.authorize_artifact(caller, &v.source, "manage")?;
        if v.pinned.get() == value {
            return Ok(());
        }
        let (db, subject) = self
            .context_database(v.owner(), caller.initiator())
            .ok_or_else(crate::access::denied)?;
        let task = match &v.source {
            Record::Task(t) if t.outcome().is_none() => Some(t),
            _ => None,
        };
        self.persist_artifacts(
            db,
            subject,
            storage,
            std::slice::from_ref(v),
            task,
            if value { "pinned" } else { "unpinned" },
            None,
        )
        .await?;
        v.pinned.set(value);
        if let Err(e) = self.store.borrow().save_artifacts(v.owner()) {
            tracing::warn!(code=%e.code,"Cannot mirror committed artifact pin");
        }
        Ok(())
    }

    pub(crate) async fn remove_artifacts(&self, items: Vec<Rc<Version>>) -> Result<(), SporeError> {
        if items.is_empty() {
            return Ok(());
        }
        // Check the whole selection before touching any file.
        for v in &items {
            v.check()?;
            if v.in_use() {
                return Err(error("ARTIFACT_IN_USE"));
            }
        }
        let files = items
            .iter()
            .map(|v| {
                v.file.state.store(DELETING, Ordering::Release);
                v.file.clone()
            })
            .collect::<Vec<_>>();
        // Persist deletion intent before unlink so recovery can distinguish a crash from data loss.
        let owners = items
            .iter()
            .map(|v| v.owner())
            .collect::<std::collections::BTreeSet<_>>();
        for owner in &owners {
            if let Err(e) = self.store.borrow().save_artifacts(owner) {
                for file in &files {
                    file.state.store(LIVE, Ordering::Release);
                }
                return Err(e);
            }
        }
        let mut durable = std::collections::BTreeSet::new();
        if self.system_database.is_some() {
            let mut versions = Vec::new();
            for v in &items {
                let store = self.store.borrow();
                let Some(binding) = store.database_contexts.get(&v.context) else {
                    continue;
                };
                let file = &v.file;
                durable.insert(file.id.clone());
                versions.push(json!({
                    "owner":v.owner, "context":v.context, "subject":binding.subject, "name":file.name,
                    "number":v.number, "id":file.id, "checksum":file.checksum, "size":file.size,
                    "pinned":v.pinned.get(), "location":{
                        "volume":file.storage.volume_id.as_deref().unwrap_or_default(),
                        "path":file.storage.path(&file.id)
                    }
                }));
            }
            if !versions.is_empty()
                && let Err(e) = self.delete_versions(versions).await
            {
                if e.code != "DATABASE_OUTCOME_UNKNOWN" {
                    for file in &files {
                        file.state.store(LIVE, Ordering::Release);
                    }
                    for owner in &owners {
                        if self.store.borrow().save_artifacts(owner).is_err() {
                            tracing::warn!(owner, "Cannot reset artifact deletion intent");
                        }
                    }
                }
                return Err(e);
            }
        }
        let (result, removed) = tokio::task::spawn_blocking(move || {
            let mut result = Ok(());
            let mut removed = Vec::new();
            for file in files {
                if let Err(e) = file.remove() {
                    result = Err(e);
                    if !durable.contains(&file.id) {
                        file.state.store(LIVE, Ordering::Release);
                    }
                } else {
                    file.state.store(DELETED, Ordering::Release);
                    if durable.contains(&file.id) && file.storage.volume_id.is_some() {
                        removed.push(file.id.clone());
                    }
                }
            }
            (result, removed)
        })
        .await
        .map_err(|_| error("ARTIFACT_DELETE_FAILED"))?;
        self.store.borrow_mut().artifacts.retain(|_, versions| {
            versions.retain(|v| v.file.state.load(Ordering::Acquire) != DELETED);
            !versions.is_empty()
        });
        for owner in owners {
            if let Err(e) = self.store.borrow().save_artifacts(owner) {
                tracing::warn!(
                    code = %e.code,
                    owner,
                    "Artifact deletion intent retained for recovery"
                );
            }
        }
        if let Some(db) = self.system_database.as_deref()
            && !removed.is_empty()
            && super::pending::acknowledge(db, removed.iter().map(String::as_str).collect())
                .await
                .is_err()
        {
            tracing::warn!("Artifact deletion confirmation deferred to restart");
        }
        result
    }

    pub(crate) async fn clean_artifacts(&self, owner: Option<&str>) {
        let mut items = self
            .store
            .borrow()
            .artifacts
            .values()
            .flatten()
            .filter(|v| {
                v.available()
                    && owner.is_none_or(|id| id == v.owner())
                    && v.file.storage.policy != Retention::default()
            })
            .cloned()
            .collect::<Vec<_>>();
        items.sort_unstable_by_key(|v| std::cmp::Reverse(v.sequence));
        let at = now();
        let mut per_name = BTreeMap::new();
        let mut per_agent = BTreeMap::new();
        let mut obsolete = Vec::new();
        for v in &items {
            let rule = v.file.storage.policy;
            let name_count = per_name
                .entry((v.source.context_id(), v.file.name.as_str()))
                .or_insert(0usize);
            let owner_count = per_agent.entry(v.owner()).or_insert(0usize);
            let expired = rule
                .ttl_ms
                .is_some_and(|ttl| at.saturating_sub(v.created_at) >= ttl);
            let excess = rule.max_versions.is_some_and(|n| *name_count >= n)
                || rule.max_count.is_some_and(|n| *owner_count >= n);
            if expired || excess {
                if !v.pinned.get() && !v.in_use() {
                    obsolete.push(v.clone());
                }
            } else {
                *name_count += 1;
                *owner_count += 1;
            }
        }
        if let Err(e) = self.filter_retained_versions(&mut obsolete).await {
            tracing::warn!(code=%e.code,"Cannot check artifact references");
            return;
        }
        obsolete.retain(|v| v.available() && !v.pinned.get() && !v.in_use());
        if let Err(e) = self.remove_artifacts(obsolete).await {
            tracing::warn!(code = %e.code, "Artifact cleanup failed");
        }
    }
}
