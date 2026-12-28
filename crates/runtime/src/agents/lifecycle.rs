mod persistence;

use super::{
    Agent, Registry,
    startup::{Activation, Stage},
};
use crate::{error::SporeError, executor::hooks::Point};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

struct Temporary {
    agent: Arc<Agent>,
    parent: Option<String>,
    owner: Option<String>,
    creator: String,
    direct: bool,
    builder: Option<String>,
    orphaned: bool,
    pending: bool,
    subject: Option<String>,
}

#[derive(Default)]
pub(super) struct Lifecycle {
    limit: usize,
    next: Cell<u64>,
    retired: RefCell<BTreeMap<String, String>>,
    retire: tokio::sync::Notify,
    named: RefCell<BTreeSet<String>>,
    stopped: Cell<bool>,
    temporary: RefCell<BTreeMap<String, Temporary>>,
}

impl Lifecycle {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            ..Self::default()
        }
    }
}

pub(super) fn error(code: &'static str) -> SporeError {
    SporeError::new("AgentError", code, "agent", code)
}

impl Registry {
    pub fn live(&self, id: &str) -> Result<Arc<Agent>, SporeError> {
        if self.lifecycle.stopped.get() {
            return Err(error("AGENT_DISPOSED"));
        }
        self.agents
            .get(id)
            .cloned()
            .or_else(|| {
                self.lifecycle
                    .temporary
                    .borrow()
                    .get(id)
                    .filter(|t| !t.pending)
                    .map(|t| t.agent.clone())
            })
            .ok_or_else(|| error("AGENT_DISPOSED"))
    }

    pub(super) fn allows_target(
        &self,
        owner: &str,
        agent: &Agent,
        target: &str,
        creator: &str,
    ) -> bool {
        if owner == target {
            return false;
        }
        if self.agents.contains_key(target) {
            let crate::tools::Selection::Agent { executor, .. } = &agent.tools else {
                return false;
            };
            agent.targets.contains(target) && executor.enforce("agent", target, "delegate")
        } else {
            self.lifecycle
                .temporary
                .borrow()
                .get(target)
                .is_some_and(|t| t.parent.as_deref() == Some(owner) && t.creator == creator)
        }
    }

    pub fn check_source(&self, id: &str) -> Result<(), SporeError> {
        if self.remotes.contains_key(id) {
            return Err(error("A2A_FORK_UNSUPPORTED"));
        }
        match self.stage(id) {
            Stage::Forking => Err(error("AGENT_NOT_READY")),
            Stage::Denied => Err(error("AGENT_START_DENIED")),
            _ => Ok(()),
        }
    }

    pub(super) fn reject_start(&self, id: &str) {
        use super::store::Record;
        let mut entries = self.lifecycle.temporary.borrow_mut();
        let mut store = self.store.borrow_mut();
        let fork = store.stage(id) == Stage::Forking;
        let code = if fork {
            "FORK_ACCESS_DENIED"
        } else {
            "AGENT_START_DENIED"
        };
        // Include pending descendants and work delegated to other executors.
        let mut blocked = BTreeSet::from([id.to_owned()]);
        loop {
            let count = blocked.len();
            for (child, entry) in entries.iter() {
                if entry
                    .parent
                    .as_ref()
                    .is_some_and(|parent| blocked.contains(parent))
                {
                    blocked.insert(child.clone());
                }
            }
            if blocked.len() == count {
                break;
            }
        }
        let mut rejected = Vec::new();
        for record in store.records.values() {
            if let Record::Task(task) = record
                && (blocked.contains(&task.task.owner_id) || blocked.contains(task.executor_id()))
                && task.outcome().is_none()
            {
                rejected.push(task.clone());
            }
        }
        rejected.extend(
            store
                .registering
                .values()
                .filter(|task| blocked.contains(&task.task.owner_id))
                .cloned(),
        );
        // Reject affected descendants before canceling work outside the blocked agents.
        rejected.sort_by_key(|task| std::cmp::Reverse(store.lineage(task).len()));
        for task in rejected {
            store.reject(task, error(code));
        }
        // A denied start remains visible until dispose. A denied fork never became visible.
        if !fork {
            blocked.remove(id);
        }
        for child in blocked {
            self.retire(&mut entries, &child);
            store.activations.remove(&child);
            store.pending_starts.remove(&child);
            store.journals.remove(&child);
            store.queues.get_mut().remove(&child);
        }
    }

    pub fn temporary(
        &self,
        agent: Agent,
        caller: &crate::access::Access,
        parent: Option<&str>,
        requested_id: Option<String>,
    ) -> Result<String, SporeError> {
        self.register_temporary(
            &mut self.store.borrow_mut(),
            agent,
            caller,
            parent,
            requested_id,
        )
    }

    pub(super) fn register_temporary(
        &self,
        store: &mut super::store::Store,
        mut agent: Agent,
        caller: &crate::access::Access,
        parent: Option<&str>,
        requested_id: Option<String>,
    ) -> Result<String, SporeError> {
        let mut entries = self.lifecycle.temporary.borrow_mut();
        if entries.len() >= self.lifecycle.limit {
            return Err(error("TEMPORARY_AGENT_LIMIT"));
        }
        let creator = caller.initiator();
        let owner = match parent {
            None => Some(creator.into()),
            Some(id) => entries.get(id).and_then(|t| t.owner.clone()),
        };
        let id = if let Some(id) = requested_id {
            // Old handles and task history still refer to the ID after dispose.
            if self.agents.contains_key(&id)
                || !self.lifecycle.named.borrow_mut().insert(id.clone())
            {
                return Err(error("AGENT_ID_IN_USE"));
            }
            id
        } else if self.system_database.is_some()
            || parent
                .and_then(|id| store.journals.get(id))
                .is_some_and(|j| j.builder)
        {
            // Lazy recovery must not reuse a sequential ID allocated before the builder runs.
            format!("temporary-{}", uuid::Uuid::new_v4())
        } else {
            loop {
                let next = self
                    .lifecycle
                    .next
                    .get()
                    .checked_add(1)
                    .ok_or_else(|| error("TEMPORARY_AGENT_LIMIT"))?;
                self.lifecycle.next.set(next);
                let id = format!("temporary-{next}");
                if !self.agents.contains_key(&id) {
                    break id;
                }
            }
        };
        if let crate::tools::Selection::Agent { executor, .. } = &mut agent.tools {
            executor.subject = format!("agent:{id}");
        }
        if let Some(start) = Activation::new(
            &id,
            &agent,
            Some(caller),
            parent,
            crate::executor::fiber::Turn::defer(&store.wake),
        ) {
            if start.stage.get() != Stage::Ready {
                store.pending_starts.insert(id.clone());
                store.wake.notify_one();
            }
            store.activations.insert(id.clone(), start);
        }
        if let Some(parent) = parent
            && let Some(journal) = store.journals.get(parent)
            && let Some(base) = self
                .agents
                .get(parent)
                .or_else(|| entries.get(parent).map(|t| &t.agent))
            && let Some(child) = journal.child(&id, creator, base, &agent)
        {
            store.journals.insert(id.clone(), child);
        }
        if let crate::access::AgentAuthority::Configured(source) = &agent.authority
            && let Some(rule) = store.retention.get(source)
        {
            store.track_tasks(&id, rule.policy);
        }
        let builder = match parent {
            Some(parent) => entries.get(parent).and_then(|t| t.builder.clone()),
            None => Some(id.clone()),
        };
        entries.insert(
            id.clone(),
            Temporary {
                direct: caller.is_direct(),
                builder,
                agent: Arc::new(agent),
                creator: creator.into(),
                orphaned: false,
                pending: false,
                subject: None,
                parent: parent.map(str::to_owned),
                owner,
            },
        );
        Ok(id)
    }

    pub(super) fn temporary_limit(&self) -> usize {
        self.lifecycle.limit
    }

    pub(super) fn can_restore_forks(&self, ids: &BTreeSet<&str>) -> bool {
        let entries = self.lifecycle.temporary.borrow();
        let reserved = self.lifecycle.named.borrow();
        let mut count = entries.len();
        for &id in ids {
            if !entries.contains_key(id) {
                if self.agents.contains_key(id) || reserved.contains(id) {
                    return false;
                }
                count += 1;
            }
        }
        count <= self.lifecycle.limit
    }

    fn builder_ids(&self, root: &str) -> Vec<String> {
        self.lifecycle
            .temporary
            .borrow()
            .iter()
            .filter(|(key, t)| *key == root || t.builder.as_deref() == Some(root))
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub(super) fn rollback_builder(&self, staged: &super::store::Store, root: &str) {
        // Dropping armed observers would report cancellation for tasks we never adopted.
        for record in staged.records.values() {
            if let super::store::Record::Task(task) = record {
                task.discard_observers();
            }
        }
        let ids = self.builder_ids(root);
        let mut entries = self.lifecycle.temporary.borrow_mut();
        let mut names = self.lifecycle.named.borrow_mut();
        for id in ids {
            self.retire(&mut entries, &id);
            names.remove(&id);
        }
    }

    pub(super) fn reserve_fork_id(&self, id: &str, builder: bool) -> anyhow::Result<()> {
        if id
            .strip_prefix("temporary-")
            .is_some_and(super::store::valid_id)
        {
            anyhow::ensure!(
                !self.lifecycle.named.borrow().contains(id)
                    && !self.lifecycle.temporary.borrow().contains_key(id),
                "occupied temporary agent ID"
            );
            return Ok(());
        }
        anyhow::ensure!(!builder, "invalid builder fork ID");
        let n = id
            .strip_prefix("temporary-")
            .and_then(|v| v.parse::<u64>().ok());
        let Some(n) = n.filter(|n| *n > 0 && *n < u64::MAX && id == format!("temporary-{n}"))
        else {
            anyhow::bail!("invalid temporary agent ID")
        };
        self.lifecycle.next.set(self.lifecycle.next.get().max(n));
        Ok(())
    }

    pub(crate) fn authorized(
        &self,
        caller: &crate::access::Access,
        id: &str,
        action: &str,
    ) -> Result<Arc<Agent>, SporeError> {
        let agent = self.live(id)?;
        if !self.can_access_agent(caller, id, &agent, action) {
            return Err(crate::access::denied());
        }
        if action == "fork" {
            self.check_source(id)?;
        }
        Ok(agent)
    }

    pub(crate) fn check_access(
        &self,
        caller: &crate::access::Access,
        id: &str,
        action: &str,
    ) -> bool {
        if let Some(creator) = self.creator(id)
            && let Ok(agent) = self.live(id)
        {
            return caller.owns(&creator, id, action)
                && caller.check_agent(&agent.authority, id, action, true);
        }
        caller.check(&format!("agent:{id}"), action, true)
    }

    pub(crate) fn dispose_as(
        &self,
        caller: &crate::access::Access,
        id: &str,
    ) -> Result<(), SporeError> {
        if self.check_dispose(caller, id)? {
            self.release(&mut self.lifecycle.temporary.borrow_mut(), id, "dispose");
        }
        Ok(())
    }

    pub(crate) fn can_access_agent(
        &self,
        caller: &crate::access::Access,
        id: &str,
        agent: &Agent,
        action: &str,
    ) -> bool {
        self.creator(id)
            .is_none_or(|creator| caller.owns(&creator, id, action))
            && caller.agent_action(&agent.authority, id, action)
    }

    pub fn creator(&self, id: &str) -> Option<String> {
        self.lifecycle
            .temporary
            .borrow()
            .get(id)
            .map(|t| t.creator.clone())
    }

    pub fn children(&self, id: &str, creator: &str) -> Vec<String> {
        self.lifecycle
            .temporary
            .borrow()
            .iter()
            .filter(|(child, t)| {
                !t.pending
                    && t.parent.as_deref() == Some(id)
                    && t.creator == creator
                    && self.stage(child) != Stage::Forking
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    fn check_dispose(&self, caller: &crate::access::Access, id: &str) -> Result<bool, SporeError> {
        if let Ok(agent) = self.live(id)
            && !caller.agent_action(&agent.authority, id, "manage")
        {
            return Err(crate::access::denied());
        }
        if self.agents.contains_key(id) {
            return Err(error("AGENT_PERSISTENT"));
        }
        let entries = self.lifecycle.temporary.borrow();
        let Some(t) = entries.get(id) else {
            return Ok(false);
        };
        if t.creator != caller.initiator() {
            return Err(error("AGENT_ACCESS_DENIED"));
        }
        if t.pending
            || entries.values().any(|t| t.parent.as_deref() == Some(id))
            || self.store.borrow().busy(id)
        {
            return Err(error("AGENT_BUSY"));
        }
        Ok(true)
    }

    fn release(&self, entries: &mut BTreeMap<String, Temporary>, id: &str, reason: &str) {
        let mut store = self.store.borrow_mut();
        store.journals.remove(id);
        let hooks = store.activations.remove(id);
        if let Some(start) = &hooks {
            store.pending_starts.remove(id);
            start.notify_disposal(Point::BeforeDispose, reason, &store.notifications);
        }
        store.queues.borrow_mut().remove(id);
        self.retire(entries, id);
        if let Some(start) = hooks {
            start.notify_disposal(Point::AfterDispose, reason, &store.notifications);
        }
    }

    pub fn instance_exit(&self, id: &str) {
        let mut entries = self.lifecycle.temporary.borrow_mut();
        for entry in entries.values_mut().filter(|t| t.creator == id) {
            entry.orphaned = true;
        }
        let store = self.store.borrow();
        store.cancel_matching(|record| {
            let t = &record.task;
            (!t.request.detached && t.initiator == id)
                || [t.owner_id.as_str(), record.executor_id()]
                    .iter()
                    .any(|key| {
                        entries.get(*key).is_some_and(|agent| {
                            agent.owner.as_deref() == Some(id)
                                || (agent.orphaned && record.executor.get().is_none())
                        })
                    })
        });
        drop(store);
        drop(entries);
        self.release_orphans();
        let mut store = self.store.borrow_mut();
        if !store.persistent() {
            store.persistent_groups.remove(id);
        }
    }

    pub(super) fn release_orphans(&self) {
        let mut entries = self.lifecycle.temporary.borrow_mut();
        let store = self.store.borrow();
        // Keep the entire parent chain while a detached task is still running.
        let mut keep = BTreeSet::new();
        for (id, entry) in entries.iter().filter(|(_, t)| t.orphaned) {
            if entry.pending || store.has_pending(id) {
                keep.insert(id.clone());
                let mut parent = entry.parent.as_ref();
                while let Some(key) = parent {
                    if !keep.insert(key.clone()) {
                        break;
                    }
                    parent = entries.get(key).and_then(|t| t.parent.as_ref());
                }
            }
        }
        let retired: Vec<_> = entries
            .iter()
            .filter(|(id, entry)| entry.orphaned && !keep.contains(*id))
            .map(|(id, _)| id.clone())
            .collect();
        drop(store);
        for id in retired {
            self.release(&mut entries, &id, "instanceExit");
        }
    }

    pub fn shutdown(&self) {
        self.lifecycle.stopped.set(true);
        let mut store = self.store.borrow_mut();
        store.shutdown();
        let hooks = std::mem::take(&mut store.activations);
        for agent in hooks.values() {
            agent.notify_disposal(Point::BeforeDispose, "shutdown", &store.notifications);
        }
        store.queues.borrow_mut().clear();
        store.pending_starts.clear();
        let mut entries = self.lifecycle.temporary.borrow_mut();
        for (id, mut entry) in std::mem::take(&mut *entries) {
            if let Some(subject) = entry.subject.take() {
                self.lifecycle.retired.borrow_mut().insert(id, subject);
            }
        }
        self.lifecycle.retire.notify_one();
        for agent in hooks.values() {
            agent.notify_disposal(Point::AfterDispose, "shutdown", &store.notifications);
        }
    }
}
