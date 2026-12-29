use super::{Registry, Temporary, error};
use crate::{
    access::Access,
    registry::errors::AgentError,
    registry::{
        Agent,
        builder::{BuildError, Draft},
        store::Store,
    },
};
use std::{collections::BTreeMap, sync::Arc};

fn write_error(e: database::Error) -> AgentError {
    let code = match e {
        database::Error::OutcomeUnknown(_) => "DATABASE_OUTCOME_UNKNOWN",
        _ => "DATABASE_WRITE_FAILED",
    };
    AgentError::new(
        crate::registry::errors::Kind::Agent,
        code,
        "database",
        "Temporary agent write failed",
    )
}

impl Registry {
    pub(in crate::registry) fn persisted_temporary(&self, id: &str) -> bool {
        self.lifecycle
            .temporary
            .borrow()
            .get(id)
            .is_some_and(|t| t.subject.is_some())
    }

    pub async fn build_for_worker(
        &self,
        caller: &Access,
        draft: Draft,
    ) -> Result<(String, Arc<Agent>), BuildError> {
        if self.system_database.is_none() {
            return self.build_agent(caller, draft, None);
        }
        // Keep hooks, queues and restored tasks private until the complete tree is committed.
        let resume = draft.id.is_some()
            && caller.is_instance()
            && self
                .store
                .borrow()
                .persistent_groups
                .contains_key(caller.initiator());
        let mut staged = Store::default();
        let (id, agent) = self.build_agent(caller, draft, Some(&mut staged))?;
        if resume {
            self.lifecycle
                .temporary
                .borrow_mut()
                .get_mut(&id)
                .unwrap()
                .pending = true;
            if let Err(cause) = self
                .restore_builder_queue(&id, caller, &agent, &mut staged)
                .await
            {
                tracing::error!(agent_id = id, error = %cause, "Cannot restore builder tasks");
                self.rollback_builder(&staged, &id);
                return Err(error("RECOVERY_FAILED").into());
            }
        }
        let ids = self.builder_ids(&id);
        if let Err(e) = self.save_tree(ids).await {
            self.rollback_builder(&staged, &id);
            return Err(e.into());
        }
        let mut store = self.store.borrow_mut();
        if store.merge_builder(&mut staged).is_err() {
            self.rollback_builder(&staged, &id);
            return Err(error("RECOVERY_FAILED").into());
        }
        drop(store);
        if resume {
            self.prune_tasks().await;
        }
        if self.lifecycle.temporary.borrow()[&id].orphaned {
            self.instance_exit(caller.initiator());
            return Err(error("AGENT_DISPOSED").into());
        }
        Ok((id, agent))
    }

    pub(in crate::registry) fn restore_builder_journal(
        &self,
        id: &str,
        caller: &Access,
        staged: &mut Store,
        queue: &crate::registry::persistence::RecoveryQueue,
    ) -> crate::Result<()> {
        // Journal replay resolves live agents synchronously. Hide the tree again before yielding.
        let entries = &self.lifecycle.temporary;
        entries
            .borrow_mut()
            .get_mut(id)
            .ok_or_else(|| error("AGENT_DISPOSED"))?
            .pending = false;
        self.restore_tasks(staged, Some(queue), |who| {
            (who == caller.initiator()).then(|| caller.clone())
        })?;
        for key in self.builder_ids(id) {
            entries.borrow_mut().get_mut(&key).unwrap().pending = true;
        }
        Ok(())
    }

    pub async fn save_restored_agents(&self) -> crate::Result<()> {
        let ids: Vec<_> = self.lifecycle.temporary.borrow().keys().cloned().collect();
        if self.system_database.is_some() && !ids.is_empty() {
            self.save_tree(ids).await.map_err(|e| {
                crate::Error::RestoredAgents(format!(
                    "runtime.database: restored agent registration failed ({})",
                    e.code
                ))
            })?;
        }
        Ok(())
    }

    pub(in crate::registry) fn temporary_definition(
        &self,
        id: &str,
        agent: &Agent,
        creator: &str,
        parent: Option<(&str, &Agent)>,
        builder: Option<&str>,
        direct: bool,
    ) -> serde_json::Value {
        use crate::access::AgentAuthority;
        use crate::registry::recovery::Journal;
        let source = match &agent.authority {
            AgentAuthority::Configured(name) => Some(name.as_str()),
            AgentAuthority::Creator(_) => None,
        };
        let tasks = source
            .and_then(|id| {
                self.store
                    .borrow()
                    .retention
                    .get(id)
                    .map(|rule| rule.policy)
            })
            .unwrap_or_default();
        let mut spec = self.definition(id, agent, None, tasks);
        spec["creator"] = creator.into();
        spec["parent"] = parent.map(|(id, _)| id).into();
        spec["settings"]["builder"] = builder.unwrap_or_default().into();
        spec["settings"]["source"] = source.into();
        spec["settings"]["direct"] = direct.into();
        spec["settings"]["parent_signature"] = parent
            .and_then(|(id, agent)| Journal::signature(self, id, agent))
            .into();
        spec
    }

    async fn save_tree(&self, ids: Vec<String>) -> Result<(), AgentError> {
        let mut definitions = Vec::with_capacity(ids.len());
        let mut subjects = BTreeMap::new();
        {
            let mut entries = self.lifecycle.temporary.borrow_mut();
            for id in ids {
                let t = entries
                    .get_mut(&id)
                    .ok_or_else(|| error("AGENT_DISPOSED"))?;
                t.pending = true;
                let t = &entries[&id];
                let subject = self.database_subject(&t.creator);
                let parent = t
                    .parent
                    .as_deref()
                    .map(|name| {
                        let agent = self
                            .agents
                            .get(name)
                            .or_else(|| entries.get(name).map(|t| &t.agent))
                            .ok_or_else(|| error("AGENT_DISPOSED"))?;
                        Ok::<_, AgentError>((name, agent.as_ref()))
                    })
                    .transpose()?;
                let spec = self.temporary_definition(
                    &id,
                    &t.agent,
                    &subject,
                    parent,
                    t.builder.as_deref(),
                    t.direct,
                );
                subjects.insert(id, subject);
                definitions.push(spec);
            }
        }
        Self::register_definitions(self.system_database.as_ref().unwrap(), definitions)
            .await
            .map_err(write_error)?;
        let mut entries = self.lifecycle.temporary.borrow_mut();
        // An ancestor's start hook can deny this fork while the database is busy.
        if subjects.keys().any(|id| !entries.contains_key(id)) {
            self.lifecycle.retired.borrow_mut().append(&mut subjects);
            self.lifecycle.retire.notify_one();
            return Err(error("AGENT_DISPOSED"));
        }
        for (id, subject) in subjects {
            let entry = entries.get_mut(&id).unwrap();
            entry.subject = Some(subject);
            entry.pending = false;
        }
        Ok(())
    }

    pub async fn dispose_for_worker(&self, caller: &Access, id: &str) -> Result<(), AgentError> {
        if !self.check_dispose(caller, id)? {
            return Ok(());
        }
        let subject = self.lifecycle.temporary.borrow()[id].subject.clone();
        if let (Some(db), Some(subject)) = (&self.system_database, subject) {
            self.lifecycle
                .temporary
                .borrow_mut()
                .get_mut(id)
                .unwrap()
                .pending = true;
            let result = Self::mark_disposed(db, BTreeMap::from([(id.to_owned(), subject)])).await;
            let mut entries = self.lifecycle.temporary.borrow_mut();
            let Some(t) = entries.get_mut(id) else {
                return result;
            };
            t.pending = false;
            result?;
            t.subject = None;
        }
        self.release(&mut self.lifecycle.temporary.borrow_mut(), id, "dispose");
        Ok(())
    }

    pub(super) fn retire(&self, entries: &mut BTreeMap<String, Temporary>, id: &str) {
        if let Some(subject) = entries.remove(id).and_then(|t| t.subject) {
            self.lifecycle
                .retired
                .borrow_mut()
                .insert(id.to_owned(), subject);
            self.lifecycle.retire.notify_one();
        }
    }

    pub async fn record_disposals(&self) -> crate::Result<()> {
        loop {
            let retired = self.lifecycle.retired.take();
            if !retired.is_empty() {
                Self::mark_disposed(self.system_database.as_ref().unwrap(), retired)
                    .await
                    .map_err(|e| {
                        crate::Error::AgentDisposal(format!(
                            "runtime.database: agent disposal failed ({})",
                            e.code
                        ))
                    })?;
            } else if self.lifecycle.stopped.get() {
                return Ok(());
            } else {
                self.lifecycle.retire.notified().await;
            }
        }
    }

    async fn mark_disposed(
        db: &database::Database,
        retired: BTreeMap<String, String>,
    ) -> Result<(), AgentError> {
        let mut params = database::Object::new();
        params.insert(
            "agents",
            serde_json::Value::Array(
                retired
                    .into_iter()
                    .map(|(id, creator)| serde_json::json!({"id":id,"creator":creator}))
                    .collect(),
            ),
        );
        db.query(
            include_str!("../../../asset/persistence/dispose.surql"),
            params,
        )
        .await
        .map_err(write_error)?;
        Ok(())
    }
}
