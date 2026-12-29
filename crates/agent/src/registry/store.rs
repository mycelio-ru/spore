pub use super::errors::RegistrationError;
use super::events::{RegisteredTask, now};
use crate::{Concurrency, Context, Request, Task};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

fn next_id(prefix: char, initiator: &str, persistent: bool) -> String {
    if persistent || initiator.starts_with("principal:") {
        return uuid::Uuid::new_v4().to_string();
    }
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("{prefix}{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    Contexts,
    Tasks,
    Context(String),
    Children(String),
}

#[derive(Clone)]
pub enum Record {
    Context(Rc<Context>),
    Task(Rc<RegisteredTask>),
}

#[derive(Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub module: String,
    pub handler: String,
}

#[derive(Clone)]
pub struct Registration {
    pub memory: Option<crate::memory::Attachment>,
    pub request: Arc<Request>,
    pub inputs: Arc<[Arc<super::artifacts::VersionData>]>,
    pub recipient: Option<String>,
    pub hooks: Arc<[(crate::hooks::Point, Target)]>,
}

impl super::Registry {
    pub fn prepare_registration(
        &self,
        owner: &str,
        agent: &super::Agent,
        caller: &crate::access::Access,
        scope: &Scope,
        registration: &Registration,
        durable: bool,
    ) -> Result<Option<Rc<RegisteredTask>>, crate::registry::errors::AgentError> {
        if let Some(memory) = &registration.memory {
            if self.remotes.contains_key(owner)
                || agent.memory.iter().any(|b| b.id == memory.id())
                || (!durable && matches!(memory, crate::memory::Attachment::Snapshot(_)))
            {
                return Err(crate::registry::errors::denied());
            }
        }
        let recipient = registration.recipient.as_ref();
        if (!registration.inputs.is_empty()
            && self.remotes.contains_key(owner)
            && recipient.map(String::as_str) != Some(owner))
            || recipient.is_some_and(|id| !self.remotes.contains_key(id))
        {
            return Err(super::artifacts::error("ARTIFACT_REMOTE_UNSUPPORTED"));
        }
        let inputs = registration
            .inputs
            .iter()
            .map(|data| {
                self.resolve_version(caller, data)
                    .map(super::artifacts::Attachment::new)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut hooks = Vec::with_capacity(registration.hooks.len());
        for (point, target) in registration.hooks.iter() {
            let key = (*point, target.module.as_str(), target.handler.as_str());
            let hook = agent
                .task_hooks
                .iter()
                .find(|h| h.key() == key)
                .ok_or_else(crate::registry::errors::denied)?;
            hooks.push(hook.clone());
        }
        let tools = agent
            .tools
            .definitions(caller, &self.tools)
            .into_iter()
            .map(|(id, _)| id.to_owned())
            .collect();
        let who = caller.initiator();
        let task = match self.store.borrow().prepare_task(
            owner,
            who,
            scope,
            agent.concurrency,
            agent.limits,
            registration.request.clone(),
            tools,
            hooks,
            durable,
        ) {
            Ok(record) => record,
            Err(RegistrationError::Missing) => return Ok(None),
            Err(RegistrationError::Denied) => return Err(crate::registry::errors::denied()),
        };
        if let Some(id) = recipient {
            let _ = task.artifact_recipient.set(id.clone());
        }
        task.memory.replace(registration.memory.clone());
        task.input_artifacts.replace(inputs);
        if !self.agents.contains_key(owner) {
            let _ = task.authority.set(agent.authority.clone());
        }
        Ok(Some(task))
    }

    pub fn publish_registration(
        &self,
        agent: &super::Agent,
        caller: &crate::access::Access,
        scope: &Scope,
        task: Rc<RegisteredTask>,
    ) -> Result<Record, crate::registry::errors::AgentError> {
        let mut store = self.store.borrow_mut();
        if caller.subject == caller.initiator() {
            store.save_transition(&task, crate::Status::Created)?;
        }
        task.bind_transitions(agent, caller, &store.notifications);
        Ok(store.insert_registration(scope, task))
    }

    pub fn submit_task(
        &self,
        owner: &str,
        caller: &crate::access::Access,
        record: &Rc<RegisteredTask>,
    ) -> Result<(), crate::registry::errors::AgentError> {
        if record.task.owner_id != owner || record.task.initiator != caller.initiator() {
            return Err(crate::registry::errors::denied());
        }
        record.caller.get_or_init(|| caller.clone());
        self.store
            .borrow()
            .transition(record, super::events::Command::Submit)
    }
}

pub(super) enum Stop {
    Cancel(Option<&'static str>),
    Fail(crate::Status, crate::registry::errors::AgentError),
}

pub(super) type Stops = Vec<(Rc<RegisteredTask>, Stop)>;

#[derive(Default)]
pub struct Store {
    // Lifecycle checks must see in-flight registrations before they become queryable.
    pub(super) registering: BTreeMap<String, Rc<RegisteredTask>>,
    pub(super) records: BTreeMap<String, Record>,
    pub(super) activations: BTreeMap<String, Rc<super::startup::Activation>>,
    pub(super) pending_starts: BTreeSet<String>,
    pub(super) journals: BTreeMap<String, super::recovery::Journal>,
    pub(super) retention: BTreeMap<String, super::recovery::Cleanup>,
    pub(super) catalogs: BTreeMap<String, super::artifacts::Catalog>,
    pub(super) database_contexts: BTreeMap<String, super::persistence::ContextBinding>,
    pub(super) run_id: std::cell::OnceCell<uuid::Uuid>,
    pub(super) persistent_groups: BTreeMap<String, String>,
    pub(super) artifact_numbers: BTreeMap<(String, String), usize>,
    pub(super) artifact_sequence: u64,
    pub artifacts: BTreeMap<String, Vec<Rc<super::artifacts::Version>>>,
    pub(super) client_contexts: BTreeMap<(String, String, String), String>,
    pub(super) archived_tickets: BTreeMap<String, Rc<RefCell<super::a2a::files::Tickets>>>,
    pub(super) incoming_writes: BTreeMap<(String, String), Arc<tokio::sync::Mutex<()>>>,
    pub(super) incoming: BTreeMap<(String, String, String), (String, usize)>,
    pub notifications: crate::hooks::Queue,
    pub(super) pending_stops: RefCell<Vec<Stops>>,
    pub(super) stop_ready: Rc<tokio::sync::Notify>,
    pub(super) pending_cancels: RefCell<Vec<Rc<RegisteredTask>>>,
    pub(super) pending_forwards: RefCell<Vec<(Rc<RegisteredTask>, bool)>>,
    pub(super) failed_writes: Vec<super::persistence::FailedWrite>,
    pub(super) call_writes: RefCell<Vec<super::persistence::CallWrite>>,
    pub(super) input_writes: RefCell<Vec<super::events::InputWrite>>,
    pub(super) pending_inputs: RefCell<Vec<super::events::InputWrite>>,
    pub(super) wake: Arc<tokio::sync::Notify>,
    pub(super) contexts: RefCell<BTreeMap<String, std::collections::VecDeque<Rc<RegisteredTask>>>>,
    pub(super) queues: RefCell<BTreeMap<String, super::queue::Queue>>,
    index: BTreeMap<(String, String, Scope), Vec<String>>,
}

pub(super) fn valid_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id)
}

impl Store {
    pub(super) fn merge_builder(&mut self, staged: &mut Self) -> crate::Result<()> {
        if !(staged.incoming.is_empty()
            && staged.client_contexts.is_empty()
            && staged
                .records
                .keys()
                .all(|id| !self.records.contains_key(id))
            && staged.index.keys().all(|key| !self.index.contains_key(key)))
        {
            return Err(crate::Error::BuilderRecords);
        };
        self.activations.append(&mut staged.activations);
        self.pending_starts.append(&mut staged.pending_starts);
        self.records.append(&mut staged.records);
        self.index.append(&mut staged.index);
        self.journals.append(&mut staged.journals);
        self.database_contexts.append(&mut staged.database_contexts);
        if !staged.pending_stops.get_mut().is_empty() {
            self.pending_stops
                .get_mut()
                .append(staged.pending_stops.get_mut());
            self.stop_ready.notify_one();
        }
        if !staged.pending_forwards.get_mut().is_empty() {
            self.pending_forwards
                .get_mut()
                .append(staged.pending_forwards.get_mut());
            self.stop_ready.notify_one();
        }
        self.pending_inputs
            .get_mut()
            .append(staged.pending_inputs.get_mut());
        self.retention.append(&mut staged.retention);
        self.contexts.get_mut().append(staged.contexts.get_mut());
        self.merge_builder_queues(staged);
        self.wake.notify_one();
        Ok(())
    }

    pub(super) fn stable_subject<'a>(&'a self, who: &'a str) -> Option<&'a str> {
        if who.starts_with("principal:") || who.starts_with("agent:") || who.starts_with("group:") {
            return Some(who);
        }
        self.persistent_groups.get(who).map(String::as_str)
    }

    pub(super) fn restore_subject(&self, who: &str) -> crate::Result<String> {
        if self.stable_subject(who) != Some(who) {
            return Err(crate::Error::Initiator);
        }
        Ok(self
            .persistent_groups
            .iter()
            .find(|(_, key)| *key == who)
            .map_or_else(|| who.to_owned(), |(subject, _)| subject.clone()))
    }

    pub(super) fn persistent(&self) -> bool {
        !self.catalogs.is_empty() || !self.journals.is_empty()
    }

    pub fn get(&self, owner: &str, initiator: &str, scope: &Scope, id: &str) -> Option<Record> {
        self.records
            .get(id)
            .filter(|record| match record {
                Record::Context(c) => {
                    c.owner_id == owner && c.initiator == initiator && *scope == Scope::Contexts
                }
                Record::Task(record) => {
                    let t = &record.task;
                    t.owner_id == owner
                        && t.initiator == initiator
                        && match scope {
                            Scope::Contexts => false,
                            Scope::Tasks => true,
                            Scope::Context(c) => c == &t.context_id,
                            Scope::Children(p) => Some(p) == t.parent_id.as_ref(),
                        }
                }
            })
            .cloned()
    }

    pub fn for_executor(
        &self,
        executor: &str,
        initiator: &str,
        id: &str,
    ) -> Option<Rc<RegisteredTask>> {
        let Record::Task(task) = self.records.get(id)? else {
            return None;
        };
        (task.executor_id() == executor
            && task.task.initiator == initiator
            && task.outcome().is_none())
        .then(|| task.clone())
    }

    pub fn find(&self, owner: &str, initiator: &str, scope: &Scope) -> Vec<Record> {
        self.index
            .get(&(owner.into(), initiator.into(), scope.clone()))
            .into_iter()
            .flatten()
            .filter_map(|id| self.get(owner, initiator, scope, id))
            .collect()
    }

    fn index(&mut self, owner: &str, initiator: &str, scope: Scope, id: &str) {
        self.index
            .entry((owner.into(), initiator.into(), scope))
            .or_default()
            .push(id.into());
    }

    pub fn context_ids(&self, owner: &str) -> impl Iterator<Item = &String> {
        self.index
            .iter()
            .filter(move |((id, _, scope), _)| id == owner && *scope == Scope::Contexts)
            .flat_map(|(_, ids)| ids)
    }

    pub fn busy(&self, owner: &str) -> bool {
        self.has_pending(owner) || self.records.values().any(
            |r| matches!(r, Record::Task(t) if (t.task.owner_id==owner || t.executor_id()==owner) && t.outcome().is_none()),
        )
    }

    pub fn cancel_matching(&self, matches: impl Fn(&RegisteredTask) -> bool) {
        for record in self.records.values() {
            if let Record::Task(t) = record
                && t.outcome().is_none()
                && matches(t)
            {
                self.cancel(t.clone());
            }
        }
        for task in self.registering.values().filter(|t| matches(t)) {
            self.cancel(task.clone());
        }
    }

    pub(super) fn shutdown(&self) {
        // The scheduler no longer polls network requests once shutdown starts.
        for record in self.records.values() {
            if let Record::Task(task) = record {
                task.finishing.set(false);
                task.preserve_on_shutdown();
                if task.remote_live.get() {
                    task.fail(
                        crate::Status::Failed,
                        super::lifecycle::error("A2A_SHUTDOWN"),
                    );
                } else {
                    // Shutdown wakes local waiters without replacing a durable continuation with cancellation.
                    task.cancel();
                }
            }
        }
        self.pending_cancels.take();
    }

    pub(super) fn queue_cancel(&self, task: &Rc<RegisteredTask>) {
        self.pending_cancels.borrow_mut().push(task.clone());
        self.wake.notify_one();
    }

    pub(super) fn request_remote_cancel(&self, task: &Rc<RegisteredTask>) -> bool {
        if !task.remote_live.get() {
            return false;
        }
        if task.cancel_status.get() != Some("pending") {
            task.cancel_decision("pending");
            // If SendMessage is still in flight, its first Task response supplies the ID.
            if task.remote_id.get().is_some() {
                self.queue_cancel(task);
            }
        }
        true
    }

    pub fn cancel(&self, root: Rc<RegisteredTask>) {
        self.cancel_with(root, None);
    }

    pub(super) fn cancel_with(&self, root: Rc<RegisteredTask>, code: Option<&'static str>) {
        self.stop_tree(root, Some(Stop::Cancel(code)));
    }

    pub(super) fn reject(
        &self,
        root: Rc<RegisteredTask>,
        error: crate::registry::errors::AgentError,
    ) {
        self.stop_tree(root, Some(Stop::Fail(crate::Status::Rejected, error)));
    }

    pub(super) fn fail_interrupted(&self, task: Rc<RegisteredTask>) {
        self.stop_tree(
            task,
            Some(Stop::Fail(
                crate::Status::Failed,
                super::events::unknown_tool_result(),
            )),
        );
    }

    fn reserve_stop(&self, task: &Rc<RegisteredTask>, stop: Stop, writes: &mut Stops) -> bool {
        if task.outcome().is_some()
            || task.finishing.get()
            || (matches!(stop, Stop::Cancel(_)) && self.request_remote_cancel(task))
        {
            return false;
        }
        self.interrupt_generation(task);
        if task.database_registration.get() {
            task.finishing.set(true);
            if let Some(scope) = task.execution.borrow().as_ref() {
                scope.cancel();
            }
            writes.push((task.clone(), stop));
            return true;
        }
        match stop {
            Stop::Cancel(code) => task.publish_finish(task.prepare_cancel(code)),
            Stop::Fail(status, error) => task.fail(status, error),
        }
    }

    pub(super) fn registering_children(
        &self,
        parent: &str,
    ) -> impl Iterator<Item = &Rc<RegisteredTask>> {
        self.registering
            .values()
            .filter(move |t| t.task.parent_id.as_deref() == Some(parent))
    }

    pub(super) fn cancel_children(&self, root: Rc<RegisteredTask>) {
        self.stop_tree(root, None);
    }

    fn stop_tree(&self, root: Rc<RegisteredTask>, stop: Option<Stop>) {
        let mut writes = Vec::new();
        if let Some(stop) = stop
            && !self.reserve_stop(&root, stop, &mut writes)
        {
            return;
        }
        let mut pending = vec![root.clone()];
        while let Some(record) = pending.pop() {
            let t = &record.task;
            for child in self.registering_children(&t.id) {
                self.reserve_stop(child, Stop::Cancel(None), &mut writes);
            }
            for child in self.find(&t.owner_id, &t.initiator, &Scope::Children(t.id.clone())) {
                if let Record::Task(child) = child
                    && self.reserve_stop(&child, Stop::Cancel(None), &mut writes)
                {
                    pending.push(child);
                }
            }
        }
        if !writes.is_empty() {
            self.pending_stops.borrow_mut().push(writes);
            self.stop_ready.notify_one();
        }
        self.after_stop(&root);
    }

    pub(super) fn after_stop(&self, root: &Rc<RegisteredTask>) {
        if root.task.parent_id.is_some() && !root.is_input_job.get() {
            let _ = self.forward_input(&self.lineage(root)[0], false);
        }
        self.wake.notify_one();
    }

    pub fn context(
        &mut self,
        owner: &str,
        initiator: &str,
        concurrency: Concurrency,
    ) -> Rc<Context> {
        let id = next_id(
            'c',
            initiator,
            self.catalogs.contains_key(owner) || self.journals.contains_key(owner),
        );
        self.insert_context(id, owner, initiator, concurrency)
    }

    pub(super) fn insert_context(
        &mut self,
        id: String,
        owner: &str,
        initiator: &str,
        concurrency: Concurrency,
    ) -> Rc<Context> {
        let context = Rc::new(Context {
            id: id.clone(),
            owner_id: owner.into(),
            initiator: initiator.into(),
            concurrency,
        });
        self.index(owner, initiator, Scope::Contexts, &id);
        self.records.insert(id, Record::Context(context.clone()));
        context
    }

    #[cfg(feature = "test-utils")]
    pub fn records(&self) -> &BTreeMap<String, Record> {
        &self.records
    }

    #[cfg(any(test, feature = "test-utils"))]
    pub fn task(
        &mut self,
        owner: &str,
        initiator: &str,
        scope: &Scope,
        default: Concurrency,
        limits: crate::limits::Limits,
        request: Arc<Request>,
        tools: Vec<String>,
        hooks: Vec<crate::hooks::Hook>,
    ) -> Result<Record, RegistrationError> {
        let task = self.prepare_task(
            owner, initiator, scope, default, limits, request, tools, hooks, false,
        )?;
        Ok(self.insert_registration(scope, task))
    }

    pub(super) fn prepare_task(
        &self,
        owner: &str,
        initiator: &str,
        scope: &Scope,
        default: Concurrency,
        mut limits: crate::limits::Limits,
        mut request: Arc<Request>,
        mut tools: Vec<String>,
        mut hooks: Vec<crate::hooks::Hook>,
        durable: bool,
    ) -> Result<Rc<RegisteredTask>, RegistrationError> {
        use RegistrationError::*;
        let parent = match scope {
            Scope::Children(parent) => {
                let Some(Record::Task(task)) = self.get(owner, initiator, &Scope::Tasks, parent)
                else {
                    return Err(Missing);
                };
                if task.finishing.get() || task.finished_at().is_some() {
                    return Err(Denied);
                }
                limits = task.limits();
                if task.task.request.require_approval {
                    Arc::make_mut(&mut request).require_approval = true;
                }
                tools.retain(|id| task.task.tools.contains(id));
                hooks.retain(|h| !task.hooks.iter().any(|p| p.key() == h.key()));
                hooks.splice(..0, task.hooks.iter().cloned());
                Some(parent.clone())
            }
            Scope::Contexts => return Err(Missing),
            _ => None,
        };
        let limits = limits.tightened(&request.limits).ok_or(Denied)?;
        if let Some(ids) = &request.tools {
            if ids.iter().any(|id| !tools.contains(id)) {
                return Err(Denied);
            }
            tools.retain(|id| ids.contains(id));
        }
        let persistent =
            durable || self.catalogs.contains_key(owner) || self.journals.contains_key(owner);
        let (context_id, concurrency) = match scope {
            Scope::Context(id) => {
                let Some(Record::Context(context)) =
                    self.get(owner, initiator, &Scope::Contexts, id)
                else {
                    return Err(Missing);
                };
                (context.id.clone(), context.concurrency)
            }
            _ => (next_id('c', initiator, persistent), default),
        };
        let id = next_id('t', initiator, persistent);
        Ok(Rc::new(RegisteredTask::new(
            Task {
                id,
                limits,
                owner_id: owner.into(),
                initiator: initiator.into(),
                context_id,
                parent_id: parent,
                created_at: now(),
                request,
                tools,
            },
            concurrency,
            hooks,
        )))
    }

    pub(super) fn insert_registration(
        &mut self,
        scope: &Scope,
        task: Rc<RegisteredTask>,
    ) -> Record {
        if !matches!(scope, Scope::Context(_)) {
            let t = &task.task;
            self.insert_context(
                t.context_id.clone(),
                &t.owner_id,
                &t.initiator,
                task.concurrency,
            );
        }
        self.insert_task(task.clone());
        Record::Task(task)
    }

    // Only called synchronously before a new task is returned to its creator.
    pub(super) fn rollback_registration(&mut self, task: &RegisteredTask, scope: &Scope) {
        let t = &task.task;
        let mut remove = |scope, id: &str| {
            let key = (t.owner_id.clone(), t.initiator.clone(), scope);
            if let Some(ids) = self.index.get_mut(&key) {
                ids.retain(|item| item != id);
                if ids.is_empty() {
                    self.index.remove(&key);
                }
            }
        };
        remove(Scope::Tasks, &t.id);
        remove(Scope::Context(t.context_id.clone()), &t.id);
        self.records.remove(&t.id);
        if let Scope::Children(parent) = scope {
            remove(Scope::Children(parent.clone()), &t.id);
        }
        if !matches!(scope, Scope::Context(_)) {
            remove(Scope::Contexts, &t.context_id);
            self.records.remove(&t.context_id);
        }
    }

    pub(super) fn remove_tasks(&mut self, removed: &BTreeSet<String>) {
        if removed.is_empty() {
            return;
        }
        // An artifact outlives its producer. Do not retain the task's event log through its source.
        for (cid, versions) in &mut self.artifacts {
            let Some(Record::Context(context)) = self.records.get(cid) else {
                continue;
            };
            for v in versions {
                if matches!(&v.source,Record::Task(t) if removed.contains(&t.task.id)) {
                    Rc::make_mut(v).source = Record::Context(context.clone());
                }
            }
        }
        for id in removed {
            self.records.remove(id);
        }
        self.index.retain(|_, ids| {
            ids.retain(|id| !removed.contains(id));
            !ids.is_empty()
        });
    }

    pub(super) fn insert_task(&mut self, record: Rc<RegisteredTask>) {
        let t = &record.task;
        self.index(&t.owner_id, &t.initiator, Scope::Tasks, &t.id);
        self.index(
            &t.owner_id,
            &t.initiator,
            Scope::Context(t.context_id.clone()),
            &t.id,
        );
        if let Some(p) = &t.parent_id {
            self.index(&t.owner_id, &t.initiator, Scope::Children(p.clone()), &t.id);
        }
        self.records.insert(t.id.clone(), Record::Task(record));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input() -> Arc<Request> {
        Arc::new(Request {
            limits: Default::default(),
            message: Arc::new(inference::llm::Message::Text {
                role: "user".into(),
                content: "private".into(),
            }),
            metadata: serde_json::json!({"initiator":"bob"}),
            tools: None,
            priority: 0,
            require_approval: false,
            detached: false,
        })
    }

    #[test]
    fn unpublished_child_blocks_cleanup_and_follows_parent_cancellation() {
        let mut store = Store::default();
        let Ok(Record::Task(root)) = store.task(
            "a",
            "alice",
            &Scope::Tasks,
            Concurrency::Sequential,
            Default::default(),
            input(),
            vec![],
            vec![],
        ) else {
            panic!("root")
        };
        let children = Scope::Children(root.task.id.clone());
        let Ok(child) = store.prepare_task(
            "a",
            "alice",
            &children,
            root.concurrency,
            root.limits(),
            input(),
            vec![],
            vec![],
            true,
        ) else {
            panic!("child")
        };
        store
            .registering
            .insert(child.task.id.clone(), child.clone());
        store.track_tasks(
            "a",
            super::super::TaskRetention {
                max_count: Some(0),
                ttl_ms: None,
            },
        );
        store.cancel(root.clone());
        assert_eq!(child.status(), crate::Status::Canceled);
        assert!(store.busy("a") && store.has_pending("a"));
        assert!(store.find("a", "alice", &children).is_empty());
        store.clean_tasks(now());
        assert_eq!(store.records.len(), 2);
        store.registering.clear();
        store.clean_tasks(now());
        assert!(!store.busy("a") && !store.records.contains_key(&root.task.id));
    }

    #[test]
    fn private_records_are_scoped_before_lookup_or_insertion() {
        let mut store = Store::default();
        let request = input();
        let result = store.task(
            "a",
            "alice",
            &Scope::Tasks,
            Concurrency::Sequential,
            Default::default(),
            request.clone(),
            vec![],
            vec![],
        );
        let Ok(Record::Task(task)) = result else {
            panic!("task expected")
        };
        let dialog = Scope::Context(task.task.context_id.clone());
        let children = Scope::Children(task.task.id.clone());
        for (owner, initiator) in [("a", "bob"), ("b", "alice")] {
            assert!(
                store
                    .get(owner, initiator, &Scope::Contexts, &task.task.context_id)
                    .is_none()
            );
            for scope in [&Scope::Tasks, &dialog, &children] {
                assert!(store.get(owner, initiator, scope, &task.task.id).is_none());
                assert!(store.find(owner, initiator, scope).is_empty());
            }
            for scope in [&dialog, &children] {
                assert!(matches!(
                    store.task(
                        owner,
                        initiator,
                        scope,
                        Concurrency::Sequential,
                        Default::default(),
                        request.clone(),
                        vec![],
                        vec![],
                    ),
                    Err(RegistrationError::Missing)
                ));
            }
        }
        let Some(Record::Task(saved)) = store.get("a", "alice", &dialog, &task.task.id) else {
            panic!("missing record")
        };
        assert!(Rc::ptr_eq(&task, &saved));
        assert_eq!(store.records.len(), 2);
    }
}
