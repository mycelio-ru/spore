mod temporary;
mod turn;
use temporary::{Agents, Source};

use super::{ContextBinding, Registry, TaskRevision, queries};
use crate::{
    agents::{
        events::{InputWrite, RegisteredTask},
        recovery,
        store::{Record, Scope, Store, valid_id},
    },
    config::Config,
    instance::Instance,
};
use agent::{Concurrency, Request, Status, Task};
use anyhow::{Result, ensure};
use database::Object;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::Arc,
};

#[derive(Deserialize)]
struct Entry {
    tid: String,
    cid: String,
    mode: Concurrency,
    owner: String,
    subject: String,
    parent_id: Option<String>,
    submission: u64,
    queued: Option<Queued>,
    journal: Option<recovery::JournalHead>,
}

pub(crate) struct RecoveryQueue {
    pub(in crate::agents) journal_ids: BTreeMap<String, Vec<String>>,
    entries: Vec<Entry>,
    pub(in crate::agents) journal: BTreeMap<String, recovery::JournalHead>,
}

impl RecoveryQueue {
    async fn read(
        db: &database::Database,
        builder: &str,
        mut journal_ids: BTreeMap<String, Vec<String>>,
    ) -> Result<Self> {
        let mut params = Object::new();
        params.insert("builder", builder.to_owned());
        let mut entries: Vec<Entry> =
            queries::select(db, include_str!("restore.surql"), params).await?;
        let journal: BTreeMap<_, _> = entries
            .iter_mut()
            .filter_map(|e| e.journal.take().map(|head| (e.tid.clone(), head)))
            .collect();
        // The queue excludes completed tasks. Probe only keys present in the legacy journal.
        for ids in journal_ids.values_mut() {
            let mut covered = BTreeSet::new();
            for batch in ids.chunks(512) {
                let mut params = Object::new();
                params.insert("ids", serde_json::json!(batch));
                let sql = "SELECT VALUE record::id(id) FROM $ids.map(|$key| type::record('agent_task', $key))";
                covered.extend(queries::select::<String>(db, sql, params).await?);
            }
            ids.retain(|id| !covered.contains(id) || journal.contains_key(id));
        }
        Ok(Self {
            entries,
            journal,
            journal_ids,
        })
    }
}

#[derive(Deserialize)]
struct Queued {
    executor: String,
    owner_hash: String,
    executor_hash: Option<String>,
    signature: String,
    waiting_for: Vec<String>,
    inputs: Vec<Value>,
    remote: Option<recovery::RemoteState>,
    recipient: Option<String>,
    a2a: Option<String>,
    client_context: Option<String>,
    question: Option<String>,
    input_job: bool,
    handler: Option<String>,
    jobs: Option<Vec<InputJob>>,
    resume: Option<Status>,
    deferred: Option<Value>,
    status: Status,
    revision: u64,
    last_seq: usize,
    last_write: Option<String>,
    started: Option<u64>,
    expires: Option<u64>,
    history_until: u64,
    prompt_events: Vec<String>,
    approval: Option<String>,
    decision: Option<String>,
    continuation: Option<Continuation>,
    calls: Vec<SavedCall>,
    created: u64,
    priority: i32,
    limits: agent::limits::Overrides,
    usage: Value,
    tools: Vec<String>,
    hooks: Vec<String>,
    metadata: Value,
    require_approval: bool,
    detached: bool,
}

#[derive(Deserialize)]
struct InputJob {
    tid: String,
    finished: bool,
    valid: bool,
    question: Option<Value>,
    reply: Option<Value>,
}

#[derive(Deserialize)]
struct SavedCall {
    cid: String,
    state: String,
    target: String,
    tool_call_id: String,
    step: u64,
    decision: Option<String>,
}

#[derive(Deserialize)]
struct Continuation {
    call_id: Option<String>,
    remaining: Option<usize>,
    elapsed_ms: u64,
    mcp: Vec<String>,
    input_after: bool,
    window: Option<Value>,
}

impl Entry {
    fn consistent(&self, store: &Store) -> bool {
        let Some(Record::Task(task)) = store.records.get(&self.tid) else {
            return false;
        };
        let saved = &self.queued.as_ref().unwrap().waiting_for;
        let delegates = task.delegates.borrow();
        let ids: BTreeSet<_> = saved.iter().collect();
        if ids.len() != saved.len()
            || ids.len() != delegates.len()
            || !delegates.iter().all(|t| ids.contains(&t.task.id))
        {
            return false;
        }
        let budget = task.budget.borrow();
        let mut minimum = budget.own;
        for child in store.find(
            &self.owner,
            &task.task.initiator,
            &Scope::Children(self.tid.clone()),
        ) {
            if let Record::Task(child) = child {
                minimum.add(child.budget.borrow().tree);
            }
        }
        let total = budget.tree;
        total.input_tokens >= minimum.input_tokens
            && total.output_tokens >= minimum.output_tokens
            && total.total_tokens >= minimum.total_tokens
            && (!minimum.incomplete || total.incomplete)
    }
}

// A skipped predecessor blocks its context and, transitively, every tree waiting on it.
fn admit_trees<'a>(
    entries: &'a [Entry],
    store: &Store,
    ready: &BTreeMap<&str, (&'a str, Rc<RegisteredTask>)>,
    agents: &'a Agents<'_>,
) -> (BTreeSet<&'a str>, BTreeSet<&'a str>) {
    let mut pending = Vec::new();
    let mut previous = BTreeMap::new();
    let mut next = BTreeMap::<_, Vec<_>>::new();
    for entry in entries {
        if entry.submission == 0
            || entry.mode == Concurrency::Parallel
            || store.records.contains_key(&entry.tid)
        {
            continue;
        }
        let root = ready
            .get(entry.tid.as_str())
            .map_or(entry.tid.as_str(), |(root, _)| *root);
        if !ready.contains_key(entry.tid.as_str()) {
            pending.push(root);
        }
        if let Some(head) = previous.insert(&entry.cid, root) {
            next.entry(head).or_default().push(root);
        }
    }
    let mut block = |mut pending: Vec<&'a str>, blocked: &mut BTreeSet<&'a str>| {
        while let Some(root) = pending.pop() {
            if blocked.insert(root) {
                pending.extend(next.remove(root).unwrap_or_default());
            }
        }
    };
    let mut blocked = BTreeSet::new();
    block(pending, &mut blocked);
    let mut trees = BTreeMap::<_, BTreeSet<_>>::new();
    for (root, task) in ready.values() {
        let ids = trees.entry(*root).or_default();
        agents.require(&task.task.owner_id, ids);
        agents.require(task.executor_id(), ids);
    }
    // Count each shared ancestor once, and reserve the entire chain or none of it.
    let mut required = BTreeSet::new();
    let mut admitted = Vec::new();
    for entry in entries {
        let root = entry.tid.as_str();
        let Some(ids) = trees.get(root) else { continue };
        if ids.is_empty() || blocked.contains(root) {
            continue;
        }
        let mut candidate = required.clone();
        candidate.extend(ids);
        if agents.registry.can_restore_forks(&candidate) {
            admitted.push(root);
            required = candidate;
        } else {
            block(vec![root], &mut blocked);
            let before = admitted.len();
            admitted.retain(|id| !blocked.contains(id));
            if before != admitted.len() {
                required = admitted
                    .iter()
                    .flat_map(|id| trees[id].iter().copied())
                    .collect();
            }
        }
    }
    (blocked, required)
}

impl Registry {
    pub(crate) async fn restore_database_queue(
        &self,
        config: &Config,
        initial: &[Instance],
    ) -> Result<()> {
        if let Some(db) = self.system_database.as_deref() {
            let ids = self.store.borrow().journal_ids()?;
            let queue = RecoveryQueue::read(db, "", ids).await?;
            self.restore_calls(config, initial, Some(&queue))?;
            self.reconcile_artifacts(db).await?;
            self.restore_versions(db).await?;
            self.restore_queue(Source::Runtime(config, initial), None, queue)
                .await?;
            self.store.borrow_mut().link_task_artifacts()?;
            // A committed dispatch without a remote ID cannot be queried or safely repeated.
            let unknown = self
                .store
                .borrow()
                .records
                .values()
                .filter_map(|record| match record {
                    Record::Task(task)
                        if task.database_registration.get()
                            && task.status() == Status::Working
                            && task.remote_observe.get()
                            && task.remote_id.get().is_none() =>
                    {
                        Some(task.clone())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            for task in unknown {
                self.finish_turn(
                    &task,
                    task.phase_id.get(),
                    Err(crate::agents::lifecycle::error("A2A_SEND_UNKNOWN")),
                )
                .await;
            }
            self.prune_tasks().await;
        }
        Ok(())
    }

    pub(in crate::agents) async fn restore_builder_queue(
        &self,
        id: &str,
        caller: &crate::access::Access,
        agent: &Arc<super::Agent>,
        staged: &mut Store,
    ) -> Result<()> {
        let db = self.system_database.as_deref().unwrap();
        let queue = RecoveryQueue::read(db, id, staged.journal_ids()?).await?;
        if !staged.journals.is_empty() {
            self.restore_builder_journal(id, caller, staged, &queue)?;
        }
        self.restore_queue(Source::Builder(id, caller, agent), Some(staged), queue)
            .await
    }

    async fn restore_queue(
        &self,
        source: Source<'_>,
        output: Option<&mut Store>,
        queue: RecoveryQueue,
    ) -> Result<()> {
        let db = self.system_database.as_deref().unwrap();
        let entries = queue.entries;
        let mut agents = Agents::new(self, source);
        let mut children = BTreeMap::<&str, Vec<&Entry>>::new();
        let mut roots = Vec::new();
        for entry in &entries {
            if let Some(parent) = &entry.parent_id {
                children.entry(parent).or_default().push(entry);
            } else {
                roots.push(entry);
            }
        }

        // Stage each tree parent first. Orphans and cycles never reach the live registry.
        let mut ready = BTreeMap::new();
        let mut forwards = Vec::new();
        let mut inputs = BTreeMap::new();
        for root in roots {
            let mut staged = Store::default();
            let mut branch = vec![root];
            let mut index = 0;
            while let Some(&entry) = branch.get(index) {
                if self.store.borrow().records.contains_key(&entry.tid)
                    || output
                        .as_deref()
                        .is_some_and(|s| s.records.contains_key(&entry.tid))
                    || !self
                        .restore_entry(&mut agents, db, &mut staged, entry)
                        .await?
                {
                    break;
                }
                branch.extend(children.remove(entry.tid.as_str()).unwrap_or_default());
                index += 1;
            }
            if index != branch.len()
                || !branch.iter().all(|entry| entry.consistent(&staged))
                || staged.restore_forwarded_inputs().is_err()
                || !self.restore_input(&agents, &staged, root, &mut inputs)
                || !branch
                    .iter()
                    .all(|entry| self.restore_hooks(&agents, &staged, entry))
            {
                for record in staged.records.values() {
                    if let Record::Task(task) = record {
                        task.discard_observers();
                    }
                }
                continue;
            }
            forwards.append(staged.pending_forwards.get_mut());
            for entry in branch {
                let Some(Record::Task(task)) = staged.records.remove(&entry.tid) else {
                    unreachable!()
                };
                ready.insert(entry.tid.as_str(), (root.tid.as_str(), task));
            }
        }

        let (blocked, required) = admit_trees(
            &entries,
            output.as_deref().unwrap_or(&self.store.borrow()),
            &ready,
            &agents,
        );
        let mut live;
        let store = if let Some(staged) = output {
            staged
        } else {
            live = self.store.borrow_mut();
            &mut *live
        };
        let mut interrupted = Vec::new();
        for entry in &entries {
            let Some((root, task)) = ready.remove(entry.tid.as_str()) else {
                continue;
            };
            if blocked.contains(root) {
                task.discard_observers();
                continue;
            }
            if let Some(record) = store.records.get(&entry.cid) {
                ensure!(
                    matches!(record, Record::Context(c) if c.owner_id == entry.owner && c.initiator == task.task.initiator && c.concurrency == entry.mode),
                    "conflicting queue context"
                );
            } else {
                store.insert_context(
                    entry.cid.clone(),
                    &entry.owner,
                    &task.task.initiator,
                    entry.mode,
                );
            }
            store
                .database_contexts
                .entry(entry.cid.clone())
                .or_insert_with(|| ContextBinding::new(entry.subject.clone(), false));
            if let Some(action) = inputs.remove(&entry.tid) {
                store.pending_inputs.get_mut().push(action);
                store.wake.notify_one();
            }
            if task.active_tool.borrow().is_some() {
                interrupted.push(task.clone());
            }
            if entry.submission != 0 {
                store.enqueue(&task);
            }
            if store.journals.contains_key(&entry.owner)
                && let Some(mid) = entry.queued.as_ref().and_then(|q| q.a2a.as_ref())
            {
                store.incoming.insert(
                    (
                        entry.owner.clone(),
                        task.task.initiator.clone(),
                        mid.clone(),
                    ),
                    (entry.tid.clone(), 1),
                );
            }
            store.insert_task(task);
        }
        store.pending_forwards.get_mut().extend(
            forwards
                .into_iter()
                .filter(|(root, _)| !blocked.contains(root.task.id.as_str())),
        );
        if !store.pending_forwards.get_mut().is_empty() {
            store.stop_ready.notify_one();
        }
        // Only stop a validated, admitted tree, after all its descendants have been linked.
        for task in interrupted {
            store.fail_interrupted(task);
        }
        store.restore_queue_order();
        agents.install(store, &required)
    }

    fn restore_input(
        &self,
        agents: &Agents<'_>,
        staged: &Store,
        entry: &Entry,
        inputs: &mut BTreeMap<String, InputWrite>,
    ) -> bool {
        let q = entry.queued.as_ref().unwrap();
        let owner = agents.get(&entry.owner).unwrap();
        let Some(target) = owner
            .input_handler
            .as_deref()
            .filter(|_| q.status == Status::InputRequired)
        else {
            return q.handler.is_none() && q.jobs.is_none();
        };
        let Some(Record::Task(root)) = staged.records.get(&entry.tid) else {
            return false;
        };
        let source = root.input_source();
        let (Some(caller), Some(executor)) = (source.caller.get(), agents.get(target)) else {
            return false;
        };
        if !self.may_delegate(&entry.owner, owner, target, executor, caller) {
            return false;
        }
        let phase = root.phase_id.get();
        // Registration and submission commit separately. Never replace a job already linked to this event.
        let action = match q.jobs.as_deref() {
            Some([]) if q.handler.is_none() => InputWrite::Start(root.clone(), phase),
            Some([job])
                if job.valid
                    && q.handler.as_ref().is_none_or(|id| id == &job.tid)
                    && job.question.as_ref().and_then(Value::as_str)
                        == Some(root.input_request(phase).as_str()) =>
            {
                if job.finished {
                    InputWrite::Apply(root.clone(), phase, job.reply.clone())
                } else {
                    let Some(Record::Task(handler)) = staged.records.get(&job.tid) else {
                        return false;
                    };
                    if !handler.is_input_job.get() {
                        return false;
                    }
                    root.input_job.set(Some(handler.clone()));
                    if handler.status() == Status::Created {
                        InputWrite::Start(root.clone(), phase)
                    } else {
                        InputWrite::Finish(root.clone(), phase, handler.clone())
                    }
                }
            }
            _ => return false,
        };
        inputs.insert(entry.tid.clone(), action);
        true
    }

    fn restore_hooks(&self, agents: &Agents<'_>, staged: &Store, entry: &Entry) -> bool {
        let Some(Record::Task(task)) = staged.records.get(&entry.tid) else {
            return false;
        };
        let q = entry.queued.as_ref().unwrap();
        if q.started.is_none() {
            return true;
        }
        let executor = agents.get(task.executor_id()).unwrap();
        let access = task.execution_caller().expect("assigned task");
        let store = self.store.borrow();
        let input_after = q.continuation.as_ref().is_some_and(|c| c.input_after);
        if (q.approval.is_some() || input_after)
            && task
                .restore_tool_observers(
                    executor,
                    access,
                    &self.tools,
                    &store.notifications,
                    input_after,
                )
                .is_err()
        {
            return false;
        }
        task.restore_observers(executor, access, &store.notifications);
        true
    }

    async fn restore_entry(
        &self,
        agents: &mut Agents<'_>,
        db: &database::Database,
        store: &mut Store,
        entry: &Entry,
    ) -> Result<bool> {
        let Some(q) = &entry.queued else {
            return Ok(false);
        };
        let Ok(who) = self.store.borrow().restore_subject(&entry.subject) else {
            return Ok(false);
        };
        let Some(caller) = agents.source.caller(&who) else {
            return Ok(false);
        };
        if !agents
            .resolve(&entry.owner, &q.owner_hash, &caller, &entry.subject)
            .await?
            || (entry.owner != q.executor
                && !agents
                    .resolve(
                        &q.executor,
                        q.executor_hash.as_deref().unwrap_or_default(),
                        &caller,
                        &entry.subject,
                    )
                    .await?)
        {
            return Ok(false);
        }
        let owner = agents.get(&entry.owner).unwrap();
        let executor = agents.get(&q.executor).unwrap();
        if !valid_id(&entry.tid)
            || !valid_id(&entry.cid)
            || entry.tid == entry.cid
            || entry.submission == u64::MAX
            || (entry.submission == 0) != (q.resume.unwrap_or(q.status) == Status::Created)
            || q.revision < 1 + u64::from(entry.submission != 0)
            || q.last_seq < 2 + usize::from(entry.submission != 0)
            || !q.metadata.is_object()
            || entry.submission != 0
                && recovery::Journal::signature(self, &q.executor, executor).as_ref()
                    != Some(&q.signature)
        {
            return Ok(false);
        }
        if !caller.agent_action(&owner.authority, &entry.owner, "view")
            || !caller.agent_action(&owner.authority, &entry.owner, "run")
        {
            return Ok(false);
        }
        let mut limits = owner.limits;
        if let Some(parent) = &entry.parent_id {
            let Some(Record::Task(parent)) = store.records.get(parent) else {
                return Ok(false);
            };
            if parent.task.owner_id != entry.owner
                || parent.task.initiator != who
                || (parent.task.request.require_approval && !q.require_approval)
                || !q.tools.iter().all(|t| parent.task.tools.contains(t))
                || !q.hooks.starts_with(
                    &parent
                        .hooks
                        .iter()
                        .map(|h| h.recovery_id())
                        .collect::<Vec<_>>(),
                )
            {
                return Ok(false);
            }
            limits = parent.limits();
        }
        if entry.owner != q.executor {
            limits = limits.for_executor(executor.limits);
        }
        let Some(limits) = limits.tightened(&q.limits) else {
            return Ok(false);
        };
        let Some(hooks) = q
            .hooks
            .iter()
            .map(|id| {
                owner
                    .task_hooks
                    .iter()
                    .find(|hook| hook.recovery_id() == *id)
                    .cloned()
            })
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(false);
        };

        if q.input_job && q.tools.iter().any(|id| id == crate::tools::REQUEST_INPUT) {
            return Ok(false);
        }
        let rows = queries::queued_events(db, &entry.owner, &entry.subject, &entry.tid, q.revision)
            .await?;
        if q.remote.is_some() && (!executor.remote || q.started.is_none()) {
            return Ok(false);
        }
        let Some(mut turn) = q.replay(entry, rows) else {
            return Ok(false);
        };
        let message = turn.dialogue[0].clone();
        let seq = turn.events.len();
        turn.events.drain(..2);
        let task = Rc::new(RegisteredTask::new(
            Task {
                id: entry.tid.clone(),
                owner_id: entry.owner.clone(),
                initiator: who.clone(),
                context_id: entry.cid.clone(),
                parent_id: entry.parent_id.clone(),
                created_at: q.created,
                limits,
                request: Arc::new(Request {
                    require_approval: q.require_approval,
                    limits: q.limits.clone(),
                    message,
                    metadata: q.metadata.clone(),
                    priority: q.priority,
                    detached: q.detached,
                    tools: Some(q.tools.clone()),
                }),
                tools: q.tools.clone(),
            },
            entry.mode,
            hooks,
        ));
        task.started_at.set(q.started);
        if q.started.is_some() {
            let Some(saved) = &q.continuation else {
                return Ok(false);
            };
            let mut prompt = task.prompt.borrow_mut();
            if entry.owner == q.executor && q.history_until != 0 {
                prompt.history_until = Some(q.history_until);
            }
            prompt.restore_working(turn.working, turn.dialogue, turn.latest_input);
            prompt.mcp.clone_from(&saved.mcp);
            task.window.replace(saved.window.clone());
        }
        task.budget.replace(turn.budget);
        if task.usage() != q.usage
            || serde_json::to_value(limits)? != serde_json::to_value(&q.limits)?
        {
            return Ok(false);
        }
        let Some(inputs) = self.restore_attachments(&caller, &q.inputs).await else {
            return Ok(false);
        };
        task.input_artifacts.replace(inputs);
        if let Some(mid) = &q.a2a {
            if entry.parent_id.is_some()
                || !q.inputs.is_empty()
                || !super::incoming::restore(db, store, owner, &task, &entry.subject, mid).await?
            {
                return Ok(false);
            }
            if let Some(alias) = &q.client_context {
                let _ = task.client_context.set(alias.clone());
            }
        }
        if let Some(recipient) = &q.recipient {
            if !self.remotes.contains_key(recipient) {
                return Ok(false);
            }
            let _ = task.artifact_recipient.set(recipient.clone());
        }
        if let Some(remote) = &q.remote {
            if remote.clone().restore(&task, None).is_err() {
                return Ok(false);
            }
            task.remote_live
                .set(remote.id.is_some() && q.deferred.is_none());
        }
        task.is_input_job.set(q.input_job);
        task.database_registration.set(true);
        task.database_write
            .set(q.last_write.as_deref().and_then(|id| id.parse().ok()));
        task.database_revision.set(Some(TaskRevision {
            revision: q.revision,
            seq,
            internal: q.last_seq - seq,
            status: q.status,
        }));
        task.submission.set(entry.submission);
        if entry.submission != 0 {
            let _ = task.executor.set(q.executor.clone());
        }
        task.resume_after_input.set(q.resume);
        task.deferred_reply.replace(q.deferred.clone());
        let remaining = q.continuation.as_ref().and_then(|c| c.remaining);
        let approval = q.approval.is_some();
        task.active_tool.replace(turn.interrupted);
        if task.restore_events(turn.events).is_err()
            || (q.status != Status::Created && task.restore_phase(remaining, approval).is_err())
            || task.status() != q.status
        {
            return Ok(false);
        }
        if !self.agents.contains_key(&entry.owner) {
            let _ = task.authority.set(owner.authority.clone());
        }
        if !self.restore_permissions(owner, executor, &task, &caller) {
            return Ok(false);
        }
        let access = if entry.owner == q.executor {
            caller.clone()
        } else {
            if agents.delegates_to(&entry.owner, &q.executor) {
                if !caller.agent_action(&owner.authority, &entry.owner, "delegate")
                    || !caller.agent_action(&executor.authority, &q.executor, "run")
                {
                    return Ok(false);
                }
                if self.store.borrow().journals.contains_key(&entry.owner) {
                    let _ = task.fork.set(recovery::Fork::capture(owner, executor));
                }
            } else if !self.may_delegate(&entry.owner, owner, &q.executor, executor, &caller) {
                return Ok(false);
            }
            let access = owner.tools.access(&caller);
            store.attach_delegate(&task, limits, access.clone())?;
            access
        };
        task.bind_transitions(executor, &access, &self.store.borrow().notifications);
        if entry.submission != 0 {
            let _ = task.caller.set(caller);
        }
        store.insert_task(task);
        Ok(true)
    }
}
