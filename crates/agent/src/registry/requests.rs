//! Commands for the thread that owns the task registry.
#[cfg(feature = "test-utils")]
tokio::task_local! {
    pub static READER: std::rc::Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<Reply, AgentError>>>;
}

use super::{
    Agent, Registry,
    artifacts::{VersionData, api},
    builder::{BuildError, Draft},
    events::Subscription,
    store::{Record, Registration, Scope},
};
use crate::Concurrency;
use crate::{access, execution::ExecutionContext, registry::errors::AgentError};
use crate::{access::AgentAuthority, registry::Turn};
use futures_util::{FutureExt, StreamExt, future::LocalBoxFuture, stream::FuturesUnordered};
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

pub enum Command {
    Read(Scope, Option<String>),
    Build(Box<Draft>),
    Inspect(&'static str),
    CheckAccess(String),
    Children,
    Dispose,
    Stats,
    PauseAgent(bool),
    Drain,
    Artifact(api::Target, api::Query),
    ChangeArtifact(api::Target, api::Change),
    CreateContext(Option<Concurrency>),
    CreateTask(Scope, Registration),
    Submit(String),
    Delegate(String, String),
    Send(String, inference::llm::Message, Option<String>),
    Wait(String),
    Control(String, super::Control),
    Field(String, &'static str),
    Memory(String, String),
    History(String, Option<String>, bool),
    Emit(String, String, serde_json::Value),
    Subscribe(String, Option<String>, bool),
    Next(String, Subscription),
    Approvals(String, Option<String>),
    ApprovalStatus(String, String),
    Decide(String, String, Option<String>),
}

// The index carries identities and ordering. The owner resolves fields on demand.
pub enum Info {
    Context {
        id: String,
        concurrency: Concurrency,
    },
    Task {
        id: String,
        context: String,
        parent: Option<String>,
        created_at: u64,
        authority: AgentAuthority,
    },
}

pub enum Reply {
    Built(Result<(String, Arc<Agent>), BuildError>),
    Agent(Arc<Agent>),
    Children(Vec<String>),
    Records(Vec<Info>),
    Artifact(api::Answer),
    Changed(Option<std::sync::Arc<VersionData>>),
    Field(Option<serde_json::Value>),
    Memory(Option<crate::memory::View>),
    TaskError(AgentError),
    Events(Vec<std::sync::Arc<crate::Event>>),
    Approvals(Vec<super::events::ApprovalInfo>),
    InvalidEvent,
    Subscribed(Option<Subscription>),
    Next(Option<(Subscription, std::sync::Arc<crate::Event>)>),
    Handled,
}

type Response = (Reply, Option<AgentAuthority>);

pub struct Request {
    execution: ExecutionContext,
    agent: String,
    pub command: Command,
    turn: std::sync::Weak<Turn>,
    started: Option<oneshot::Sender<()>>,
    reply: oneshot::Sender<Result<Response, AgentError>>,
}

pub type Client = mpsc::Sender<Request>;

type Active<'a> = FuturesUnordered<LocalBoxFuture<'a, ()>>;

pub struct Queue<'a> {
    registry: &'a Registry,
    inbox: mpsc::Receiver<Request>,
    pending: Active<'a>,
    writes: Active<'a>,
}

impl<'a> Queue<'a> {
    pub fn new(registry: &'a Registry) -> (Client, Self) {
        let (client, inbox) = mpsc::channel(64);
        (
            client,
            Self {
                registry,
                inbox,
                pending: Active::new(),
                writes: Active::new(),
            },
        )
    }

    fn schedule_writes(&self, shutdown: bool) {
        let store = self.registry.store.borrow();
        for action in store.call_writes.take() {
            self.writes
                .push(self.registry.write_call(action).boxed_local());
        }
        for action in store.input_writes.take() {
            self.writes
                .push(self.registry.write_input(action).boxed_local());
        }
        for (root, checkpoint) in store.pending_forwards.take() {
            self.writes.push(
                self.registry
                    .persist_forward(root, checkpoint)
                    .boxed_local(),
            );
        }
        let mut pending = store.pending_stops.borrow_mut();
        for mut batch in std::mem::take(&mut *pending) {
            // A failed registration never created a row to cancel.
            batch.retain(|(task, _)| task.database_registration.get());
            if batch.is_empty() {
                continue;
            }
            // The previous writer owns the event numbers until it publishes its result.
            if batch.iter().any(|(t, _)| {
                store.registering.contains_key(&t.task.id)
                    || t.submitting()
                    || (!shutdown && (t.starting.get() || t.changing.get()))
            }) {
                pending.push(batch);
            } else {
                self.writes
                    .push(self.registry.persist_stops(batch).boxed_local());
            }
        }
    }

    pub async fn step(&mut self) {
        let ready = self.registry.store.borrow().stop_ready.clone();
        tokio::select! {
            () = ready.notified() => self.schedule_writes(false),
            Some(mut request) = self.inbox.recv() => {
                let started = request.started.take();
                let active = if request.is_durable_write(self.registry) { &self.writes } else { &self.pending };
                // Start in receive order. Only operations already in progress survive in writes.
                let mut work = request.handle(self.registry).boxed_local();
                if futures_util::poll!(&mut work).is_pending() {
                    active.push(work);
                }
                if let Some(ack) = started {
                    let _ = ack.send(());
                }
            }
            Some(()) = self.pending.next(), if !self.pending.is_empty() => {}
            Some(()) = self.writes.next(), if !self.writes.is_empty() => {}
            else => std::future::pending::<()>().await,
        }
    }

    pub async fn shutdown(mut self) {
        self.inbox.close();
        self.pending.clear();
        let ready = self.registry.store.borrow().stop_ready.clone();
        loop {
            self.schedule_writes(true);
            if self.writes.is_empty() {
                break;
            }
            tokio::select! {
                () = ready.notified() => {},
                _ = self.writes.next() => {},
            }
        }
    }
}

impl Request {
    fn is_durable_write(&self, registry: &Registry) -> bool {
        // Waiting for a running task to reach a checkpoint must remain interruptible.
        if let Command::Control(id, super::Control::Pause | super::Control::Resume) = &self.command
        {
            return matches!(registry.store.borrow().records.get(id), Some(Record::Task(t))
                if t.database_registration.get() && !t.starting.get() && !t.finishing.get()
                    && (t.status()!=crate::Status::Working || t.parked()));
        }
        matches!(
            self.command,
            Command::ChangeArtifact(..)
                | Command::Artifact(_, api::Query::Pin(_))
                | Command::CreateContext(_)
                | Command::CreateTask(..)
                | Command::Send(..)
                | Command::Decide(..)
                | Command::Submit(_)
                | Command::Delegate(..)
                | Command::Build(_)
                | Command::Dispose
        )
    }

    pub async fn send(tx: &Client, agent: String, command: Command) -> Result<Reply, AgentError> {
        Self::dispatch(tx, agent, command, None).await
    }

    pub async fn dispatch(
        tx: &Client,
        agent: String,
        command: Command,
        started: Option<oneshot::Sender<()>>,
    ) -> Result<Reply, AgentError> {
        let execution = ExecutionContext::current();
        let (reply, result) = oneshot::channel();
        let closed = || super::lifecycle::error("AGENT_DISPOSED");
        tx.send(Self {
            execution: execution.clone(),
            agent: agent.clone(),
            command,
            started,
            turn: Turn::current(),
            reply,
        })
        .await
        .map_err(|_| closed())?;
        let (mut answer, authority) = result.await.map_err(|_| closed())??;
        let Some(authority) = authority else {
            return Ok(answer);
        };
        let target = match &answer {
            Reply::Built(Ok((id, _))) => id,
            _ => &agent,
        };
        if !execution.access.agent_action(&authority, target, "view") {
            return Err(crate::registry::errors::denied());
        }
        if let Reply::Approvals(items) = &mut answer
            && items.iter().any(|item| item.private.is_some())
            && !execution.access.agent_action(&authority, &agent, "approve")
        {
            for item in items {
                item.private = None;
            }
        }
        Ok(answer)
    }

    async fn apply(
        registry: &Registry,
        caller: &access::Access,
        owner: &str,
        command: Command,
    ) -> Result<Response, AgentError> {
        let who = caller.initiator();
        match command {
            Command::Build(draft) => {
                let built = registry.build_for_worker(caller, *draft).await;
                let authority = built
                    .as_ref()
                    .ok()
                    .map(|(_, agent)| agent.authority.clone());
                return Ok((Reply::Built(built), authority));
            }
            Command::Dispose => {
                registry.dispose_for_worker(caller, owner).await?;
                return Ok((Reply::Handled, None));
            }
            Command::CheckAccess(action) => {
                let allowed = registry.check_access(caller, owner, &action);
                return Ok((Reply::Field(Some(allowed.into())), None));
            }
            Command::Field(ref id, _)
            | Command::Memory(ref id, _)
            | Command::History(ref id, ..)
            | Command::Emit(ref id, ..)
            | Command::Subscribe(ref id, ..)
            | Command::Next(ref id, _)
            | Command::Approvals(ref id, _)
            | Command::ApprovalStatus(ref id, _)
            | Command::Decide(ref id, ..)
            | Command::Wait(ref id)
            | Command::Submit(ref id)
            | Command::Delegate(ref id, _)
            | Command::Send(ref id, ..)
            | Command::Control(ref id, _) => {
                let local = registry.store.borrow().get(owner, who, &Scope::Tasks, id);
                let Some(Record::Task(task)) = local else {
                    let reply = registry
                        .read_stored_task(caller, owner, id, &command, None)
                        .await?;
                    let agent = registry.authorized(caller, owner, "view")?;
                    return Ok((reply, Some(agent.authority.clone())));
                };
                if !task.can_access(caller, "view") {
                    return Err(crate::registry::errors::denied());
                }
                let authority = task
                    .authority
                    .get()
                    .cloned()
                    .unwrap_or_else(|| AgentAuthority::Configured(owner.into()));
                #[cfg(feature = "test-utils")]
                if matches!(command, Command::Field(_, "status"))
                    && let Ok(reader) = READER.try_with(Clone::clone)
                {
                    return Ok((reader(id.to_owned()).await?, Some(authority)));
                }
                let reply = if task.read_stored(&command) {
                    registry
                        .read_stored_task(caller, owner, id, &command, Some(&task))
                        .await?
                } else {
                    Self::apply_task(registry, caller, &task, command).await?
                };
                return Ok((reply, Some(authority)));
            }
            _ => {}
        }
        let agent = registry.authorized(caller, owner, "view")?;
        let answer = Self::apply_agent(registry, caller, owner, &agent, command).await?;
        Ok((answer, Some(agent.authority.clone())))
    }

    async fn apply_task(
        registry: &Registry,
        caller: &access::Access,
        task: &std::rc::Rc<super::events::RegisteredTask>,
        command: Command,
    ) -> Result<Reply, AgentError> {
        match command {
            Command::Memory(_, key) => {
                return Ok(Reply::Memory(if task.is_scratch(&key) {
                    registry.attached_memory(task, caller, &key, 0)
                } else {
                    None
                }));
            }
            Command::Wait(_) => task.wait_visible(caller).await?,
            Command::Submit(_) => registry.submit_for_worker(task, None, caller).await?,
            Command::Delegate(_, target) => {
                registry
                    .submit_for_worker(task, Some(&target), caller)
                    .await?
            }
            Command::Send(_, message, call_id) => {
                if !task.can_access(caller, "send") {
                    return Err(crate::registry::errors::denied());
                }
                registry.answer_input(task, message, call_id, None).await?;
            }
            Command::Control(_, action) => {
                registry.control_task(caller, task, action).await?;
            }
            Command::Approvals(_, id) => {
                return Ok(Reply::Approvals(task.approval_info(caller, id.as_deref())));
            }
            Command::ApprovalStatus(_, id) => {
                let item = task
                    .approval(&id)
                    .ok_or_else(super::events::invalid_state)?;
                return Ok(Reply::Field(Some(item.status.get().into())));
            }
            Command::Decide(_, id, reason) => {
                if !task.can_access(caller, "approve") {
                    return Err(crate::registry::errors::denied());
                }
                let item = task
                    .approval(&id)
                    .ok_or_else(super::events::invalid_state)?;
                registry
                    .change_phase(task, super::events::Command::Decide(item, reason))
                    .await?;
            }
            Command::Emit(_, kind, data) => {
                if task.starting.get() {
                    let mut changed = task.changes();
                    while task.starting.get() && task.outcome().is_none() {
                        changed.changed().await.expect("task holds sender");
                    }
                }
                if !task.can_access(caller, "emit") {
                    return Err(crate::registry::errors::denied());
                }
                if !task.accepts_event(&kind) {
                    return Ok(Reply::InvalidEvent);
                }
                registry.store.borrow().record(task, &kind, data)?;
            }
            Command::Subscribe(_, after, replay) => {
                let subscription = task.subscribe(after.as_deref(), replay);
                if subscription.is_some()
                    && let Some(id) = after
                    && registry.visible_event(caller, task, &id).await?.is_none()
                {
                    return Ok(Reply::Subscribed(None));
                }
                return Ok(Reply::Subscribed(subscription));
            }
            Command::Next(_, mut cursor) => {
                while let Some((next, event)) = task.next_worker_event(caller, cursor).await? {
                    if event.meta.kind == "delta" {
                        return Ok(Reply::Next(Some((next, event))));
                    }
                    if let Some(visible) =
                        registry.visible_event(caller, task, &event.meta.id).await?
                    {
                        return Ok(Reply::Next(Some((next, visible))));
                    }
                    cursor = next;
                }
                return Ok(Reply::Next(None));
            }
            Command::History(_, id, messages) => {
                let mut events = match id {
                    Some(id) => task
                        .position(&id)
                        .and_then(|i| task.at(i))
                        .into_iter()
                        .collect(),
                    None => task.snapshot(),
                };
                if messages {
                    events.retain(|e| e.meta.kind == "message");
                }
                return Ok(Reply::Events(events));
            }
            Command::Field(_, name) => {
                use super::events::Outcome;
                let value = match (name, task.outcome()) {
                    ("result", Some(Outcome::Completed(event))) => Some(event.data.clone()),
                    ("error", Some(Outcome::Failed(_, error))) => {
                        return Ok(Reply::TaskError(error.clone()));
                    }
                    ("window", _) => task.window.borrow().clone(),
                    ("remaining", _) => Some(registry.store.borrow().remaining(task)),
                    _ => task.property(name),
                };
                return Ok(Reply::Field(value));
            }
            _ => unreachable!(),
        }
        Ok(Reply::Handled)
    }

    async fn apply_agent(
        registry: &Registry,
        caller: &access::Access,
        owner: &str,
        agent: &Agent,
        command: Command,
    ) -> Result<Reply, AgentError> {
        let who = caller.initiator();
        let action = match &command {
            Command::CreateContext(_) | Command::CreateTask(..) => "run",
            Command::PauseAgent(_) | Command::Drain => "manage",
            Command::Inspect(action) => action,
            _ => "view",
        };
        if action != "view" && !registry.can_access_agent(caller, owner, agent, action) {
            return Err(crate::registry::errors::denied());
        }
        let mut items = Vec::new();
        let records = match command {
            Command::Inspect(_) => return registry.live(owner).map(Reply::Agent),
            Command::Children => return Ok(Reply::Children(registry.children(owner, who))),
            Command::Stats => {
                return Ok(Reply::Field(Some(
                    registry
                        .store
                        .borrow()
                        .stats(owner, agent.limits.max_concurrent_tasks),
                )));
            }
            Command::PauseAgent(value) => {
                registry.store.borrow().pause_agent(owner, value);
                return Ok(Reply::Handled);
            }
            Command::Drain => {
                let tasks = registry.store.borrow().drain_agent(owner);
                for task in tasks {
                    task.wait_drained(owner).await;
                }
                return Ok(Reply::Handled);
            }
            Command::Artifact(target, query) => {
                if target.owner() != owner {
                    return Err(crate::registry::errors::denied());
                }
                return registry
                    .query_artifacts(caller, &target, query)
                    .await
                    .map(Reply::Artifact);
            }
            Command::ChangeArtifact(target, change) => {
                if target.owner() != owner {
                    return Err(crate::registry::errors::denied());
                }
                return registry
                    .change_artifact(caller, &target, change)
                    .await
                    .map(Reply::Changed);
            }
            Command::CreateContext(mode) => vec![
                registry
                    .create_context(owner, who, mode.unwrap_or(agent.concurrency))
                    .await?,
            ],
            Command::Read(Scope::Contexts, id) => {
                registry.read_contexts(owner, who, id.as_deref()).await?
            }
            Command::CreateTask(scope, registration) => registry
                .register_task(owner, agent, caller, &scope, &registration)
                .await?
                .into_iter()
                .collect(),
            Command::Read(scope, id) => {
                items = registry
                    .task_index(caller, owner, &scope, id.as_deref())
                    .await?;
                let store = registry.store.borrow();
                let mut local = match id {
                    Some(id) => store.get(owner, who, &scope, &id).into_iter().collect(),
                    None => store.find(owner, who, &scope),
                };
                // Older journals can still supply local-only tasks.
                if registry.system_database.is_some() {
                    local.retain(|record| matches!(record, Record::Task(t) if !t.database_registration.get()));
                }
                local
            }
            _ => unreachable!(),
        };
        let mixed = !items.is_empty() && !records.is_empty();
        items.reserve(records.len());
        for record in records {
            items.push(match record {
                Record::Context(c) => Info::Context {
                    id: c.id.clone(),
                    concurrency: c.concurrency,
                },
                Record::Task(t) => {
                    if !t.can_access(caller, "view") {
                        return Err(crate::registry::errors::denied());
                    }
                    Info::Task {
                        id: t.task.id.clone(),
                        context: t.task.context_id.clone(),
                        parent: t.task.parent_id.clone(),
                        created_at: t.task.created_at,
                        authority: agent.authority.clone(),
                    }
                }
            });
        }
        if mixed {
            items.sort_by_key(|item| match item {
                Info::Task { created_at, .. } => *created_at,
                Info::Context { .. } => unreachable!(),
            });
        }
        Ok(Reply::Records(items))
    }

    pub async fn handle(mut self, registry: &Registry) {
        // Finish writes once I/O starts, even if the caller stops waiting.
        if self.is_durable_write(registry) {
            if !self.reply.is_closed() && !self.execution.is_stopped() {
                let result = Turn::enter(
                    self.turn,
                    Self::apply(registry, &self.execution.access, &self.agent, self.command),
                )
                .await;
                let _ = self.reply.send(result);
            }
            return;
        }
        let result = tokio::select! {
            biased;
            _ = self.reply.closed() => return,
            result = self.execution.run(Turn::enter(self.turn, Self::apply(registry, &self.execution.access, &self.agent, self.command))) => result,
        };
        if let Ok(answer) = result {
            let _ = self.reply.send(answer);
        }
    }
}

#[cfg(feature = "test-utils")]
// Registry reads run on the test's current-thread executor, including JS filter callbacks.
thread_local! {
    pub static TASK_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
