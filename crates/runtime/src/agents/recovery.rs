mod retention;
mod storage;
pub(crate) use retention::TaskRetention;
pub(super) use retention::{Cleanup, Member};
pub(crate) use storage::Backend;
pub(super) use storage::Session;
use storage::Storage;

use super::{
    Agent, Registry,
    artifacts::Upload,
    events::{Command, Outcome, RegisteredTask, now},
    persistence::{RecoveryQueue, model_identity},
    prompt::Prompt,
    store::{Record, Store, valid_id},
};
use crate::{
    config::{AgentConfig, Config},
    error::SporeError,
    executor::hooks::{Hook, Point},
    instance::Instance,
    tools,
};
use agent::{Concurrency, Event, Request, Status, Task, limits::Tokens};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::{Rc, Weak},
    sync::Arc,
};

#[derive(Serialize, Deserialize, PartialEq)]
pub(crate) struct Fork {
    model: String,
    instruction: Option<String>,
    tools: Arc<[String]>,
}

impl Fork {
    pub(super) fn capture(owner: &Agent, child: &Agent) -> Rc<Self> {
        let tools::Selection::Agent { ids, .. } = &child.tools else {
            unreachable!("validated agent tools")
        };
        Rc::new(Self {
            model: child.model.clone(),
            instruction: (child.instruction != owner.instruction)
                .then(|| child.instruction.clone()),
            tools: ids.clone(),
        })
    }

    pub(super) fn restore(
        &self,
        owner: &Agent,
        id: &str,
        caller: &crate::access::Access,
        registry: &Registry,
    ) -> Option<Agent> {
        let model = registry.models.get(&self.model)?;
        let mut child = owner.clone();
        child.memory = owner.fork_memory();
        let tools::Selection::Agent { executor, ids, .. } = &mut child.tools else {
            return None;
        };
        if (self.model != owner.model && !caller.enforce("model", &self.model, "run"))
            || !executor.enforce("model", &self.model, "run")
            || !self
                .tools
                .iter()
                .all(|id| owner.tools.contains(id) && !tools::memory::WRITE.contains(&id.as_str()))
            || self.tools.iter().collect::<BTreeSet<_>>().len() != self.tools.len()
        {
            return None;
        }
        executor.subject = format!("agent:{id}");
        *ids = self.tools.clone();
        child.model.clone_from(&self.model);
        if let Some(instruction) = &self.instruction {
            child.instruction.clone_from(instruction);
        }
        child.window =
            AgentConfig::resolve_window("temporary", owner.context, model, !self.tools.is_empty())
                .ok()?;
        Some(child)
    }
}

type Forks = Rc<Vec<(String, Rc<Fork>)>>;

#[derive(Clone)]
pub(super) struct Journal {
    pub(super) builder: bool,
    root: String,
    forks: Forks,
    creator: Option<String>,
    signatures: Arc<BTreeMap<String, String>>,
    models: Arc<BTreeMap<String, Arc<llm::Model>>>,
    persist_waits: bool,
    tools: Arc<tools::Registry>,
    storage: Storage,
}

impl Journal {
    pub(super) fn signature(registry: &Registry, id: &str, agent: &Agent) -> Option<String> {
        let tools::Selection::Agent {
            ids,
            hooks,
            approval_tools,
            ..
        } = &agent.tools
        else {
            return None;
        };
        let mut policies = Vec::new();
        let identity = if let Some(remote) = registry.remotes.get(id) {
            serde_json::json!([
                "a2a",
                id,
                remote.card.as_str(),
                remote.client_id,
                agent.window,
                agent.limits
            ])
        } else {
            let model = registry.models.get(&agent.model)?;
            let mut schemas = Vec::new();
            for id in ids.iter() {
                let schema = tools::builtin(id).or_else(|| {
                    let tool = registry.tools.get(id)?;
                    // MCP schemas are discovered lazily, after the static binding is checked.
                    let schema = tool.local_definition();
                    if schema.is_none()
                        || !tool.tool_hooks.is_empty()
                        || hooks
                            .iter()
                            .any(|h| matches!(h.point, Point::BeforeTool | Point::AfterTool))
                    {
                        policies.push((id, tool.hook_policy()));
                    }
                    Some(schema.unwrap_or(&Value::Null))
                })?;
                schemas.push((
                    id,
                    schema,
                    tools::Annotations::for_tool(&registry.tools, id).sensitive,
                ));
            }
            serde_json::json!([
                agent.model,
                model_identity(model),
                model.endpoint.as_str(),
                model.http_client,
                model.stream,
                agent.window,
                agent.instruction,
                schemas,
                approval_tools.as_ref(),
                agent.limits
            ])
        };
        let mut signature = Sha256::new();
        signature.update(identity.to_string());
        if !agent.memory.is_empty() {
            signature.update(serde_json::to_vec(agent.memory.as_ref()).ok()?);
        }
        if !policies.is_empty() {
            signature.update(serde_json::to_vec(&policies).ok()?);
        }
        for hook in hooks.iter() {
            signature.update(hook.recovery_id());
        }
        Some(format!("{:x}", signature.finalize()))
    }

    pub(super) fn new(owner: &str, agent: &Agent, backend: Backend, registry: &Registry) -> Self {
        let mut signatures = BTreeMap::new();
        if let Some(signature) = Self::signature(registry, owner, agent) {
            for id in &agent.targets {
                let target = &registry.agents[id];
                if target.input_handler.is_none()
                    && let Some(target) = Self::signature(registry, id, target)
                {
                    signatures.insert(id.clone(), format!("{signature}:{id}:{target}"));
                }
            }
            signatures.insert(owner.to_owned(), signature);
        }
        Self {
            builder: false,
            root: owner.to_owned(),
            forks: Default::default(),
            creator: None,
            signatures: Arc::new(signatures),
            models: registry.models.clone(),
            persist_waits: agent.input_handler.is_none(),
            tools: registry.tools.clone(),
            storage: Storage {
                backend,
                prefix: format!("recovery/{:x}/", Sha256::digest(owner.as_bytes())),
            },
        }
    }

    pub(super) fn child(
        &self,
        id: &str,
        creator: &str,
        parent: &Agent,
        child: &Agent,
    ) -> Option<Self> {
        if self.creator.as_deref().is_some_and(|who| who != creator) {
            return None;
        }
        let mut journal = self.clone();
        journal.creator = Some(creator.to_owned());
        Rc::make_mut(&mut journal.forks).push((id.to_owned(), Fork::capture(parent, child)));
        Some(journal)
    }

    fn task_signature(&self, task: &RegisteredTask) -> Option<String> {
        let mut signature = self.executor_signature(task)?;
        for hook in &task.hooks {
            signature.push(':');
            signature.push_str(&hook.recovery_id());
        }
        if task
            .hooks
            .iter()
            .any(|h| matches!(h.point, Point::BeforeTool | Point::AfterTool))
        {
            for id in &task.task.tools {
                if let Some(tool) = self.tools.get(id) {
                    signature.push_str(&format!(
                        "{:x}",
                        Sha256::digest(tool.hook_policy().to_string())
                    ));
                }
            }
        }
        Some(signature)
    }

    fn executor_signature(&self, task: &RegisteredTask) -> Option<String> {
        let target = task.executor_id();
        let mut signature = self.signatures.get(&self.root)?.clone();
        for (id, fork) in self.forks.iter() {
            signature = self.fork_signature(&signature, id, fork)?;
        }
        if let Some(fork) = task.fork.get() {
            return self.fork_signature(&signature, target, fork);
        }
        if target == task.task.owner_id {
            return Some(signature);
        }
        let delegated = self.signatures.get(target)?;
        if self.forks.is_empty() {
            return Some(delegated.clone());
        }
        Some(format!("{signature}:{delegated}"))
    }

    fn fork_signature(&self, owner: &str, id: &str, fork: &Fork) -> Option<String> {
        let model = self.models.get(&fork.model)?;
        let identity = serde_json::json!([
            owner,
            id,
            fork,
            model_identity(model),
            model.endpoint.as_str(),
            model.http_client,
            model.stream,
            model.max_context_tokens
        ]);
        Some(format!("{:x}", Sha256::digest(identity.to_string())))
    }
}

#[derive(Deserialize)]
pub(super) struct JournalHead {
    owner: String,
    subject: String,
    context: String,
    mode: Concurrency,
    submission: u64,
    executor: Option<String>,
    revision: u64,
    status: Status,
    last_seq: usize,
    signature: String,
}

impl JournalHead {
    fn accepts(&self, intent: &Intent, task: &Snapshot) -> bool {
        intent.lineage.len() == 1
            && matches!(intent.state, State::Ready { .. })
            && self.owner == intent.owner
            && self.subject == intent.subject
            && self.context == task.context
            && self.mode == task.concurrency
            && self.submission == task.submission
            && self.executor == task.executor
            && task
                .database_revision
                .map_or(self.signature == "legacy", |r| {
                    r.matches(self.revision, self.status, self.last_seq)
                })
    }
}

#[derive(Serialize, Deserialize)]
struct Intent {
    format: u32,
    owner: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    forks: Forks,
    subject: String,
    call: Value,
    lineage: Vec<Snapshot>,
    recovered_at: Option<u64>,
    #[serde(default)]
    state: State,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct RemoteState {
    pub(super) endpoint: String,
    pub(super) id: Option<String>,
    pub(super) context: Option<String>,
    pub(super) question: Option<String>,
    pub(super) observe: bool,
    pub(super) cancel: Option<String>,
}

impl RemoteState {
    pub(super) fn capture(record: &RegisteredTask) -> Option<Self> {
        record.remote_endpoint.get().map(|endpoint| RemoteState {
            endpoint: endpoint.clone(),
            id: record.remote_id.get().cloned(),
            context: record.remote_context_id.get().cloned(),
            question: record.remote_question.borrow().clone(),
            observe: record.remote_observe.get(),
            cancel: record.cancel_status.get().map(str::to_owned),
        })
    }

    pub(super) fn restore(
        self,
        task: &RegisteredTask,
        terminal: Option<Status>,
    ) -> anyhow::Result<()> {
        ensure!(
            !self.endpoint.is_empty()
                && self.context.as_ref().is_none_or(|id| !id.trim().is_empty())
                && self
                    .id
                    .as_ref()
                    .is_none_or(|id| !id.trim().is_empty() && self.context.is_some())
                && self
                    .question
                    .as_ref()
                    .is_none_or(|id| !id.trim().is_empty() && self.id.is_some()),
            "invalid A2A checkpoint"
        );
        let _ = task.remote_endpoint.set(self.endpoint);
        if let Some(id) = self.id {
            let _ = task.remote_id.set(id);
        }
        if let Some(ctx) = self.context {
            let _ = task.remote_context_id.set(ctx);
        }
        task.remote_question.replace(self.question);
        task.remote_observe.set(self.observe);
        task.cancel_status.set(match self.cancel.as_deref() {
            None => None,
            Some("pending") if terminal == Some(Status::Canceled) => Some("confirmed"),
            Some("pending") if matches!(terminal, Some(Status::Completed | Status::Rejected)) => {
                Some("rejected")
            }
            Some("pending" | "unknown") => Some("unknown"),
            Some("rejected") => Some("rejected"),
            Some("confirmed") => Some("confirmed"),
            Some("unsupported") => Some("unsupported"),
            _ => anyhow::bail!("invalid A2A cancellation status"),
        });
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote: Option<RemoteState>,
    id: String,
    context: String,
    concurrency: Concurrency,
    created: u64,
    started: Option<u64>,
    #[serde(default)]
    deferred: Option<Value>,
    #[serde(default)]
    waiting_for: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    database_registration: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    database_revision: Option<super::persistence::TaskRevision>,
    #[serde(default)]
    submission: u64,
    executor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fork: Option<Rc<Fork>>,
    request: Arc<Request>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    hooks: Vec<String>,
    tools: Vec<String>,
    steps: u32,
    tool_calls: u32,
    own: Tokens,
    tree: Tokens,
    #[serde(default)]
    elapsed: std::time::Duration,
    events: Vec<Arc<Event>>,
    incoming: Vec<(String, usize)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    upload_digest: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    uploads: Vec<Upload>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    output_modes: Vec<String>,
}

fn write_error() -> SporeError {
    SporeError::new(
        "AgentError",
        "RECOVERY_WRITE_FAILED",
        "agent",
        "Cannot update task journal",
    )
}

impl Store {
    fn task_journal(&self, task: &RegisteredTask) -> Option<&Journal> {
        self.journals.get(&task.task.owner_id).filter(|j| {
            j.creator
                .as_ref()
                .is_none_or(|who| who == &task.task.initiator)
        })
    }

    pub(super) fn save_call(
        &self,
        task: &Rc<RegisteredTask>,
        data: &Value,
    ) -> Result<(), SporeError> {
        let Some(journal) = self.task_journal(task) else {
            return Ok(());
        };
        self.persist(task, journal, data.clone(), State::Pending)
    }

    pub(super) fn save_transition(
        &self,
        task: &Rc<RegisteredTask>,
        target: Status,
    ) -> Result<(), SporeError> {
        let Some(journal) = self.task_journal(task) else {
            return Ok(());
        };
        let prompt = task.prompt.borrow();
        // Arguments for later calls already exist in the model response, before their toolCall events.
        let sensitive_tail = prompt.pending.as_ref().is_some_and(|calls| {
            calls
                .as_slice()
                .iter()
                .any(|call| tools::Annotations::for_tool(&journal.tools, &call.name).sensitive)
        });
        let Some(signature) = journal
            .task_signature(task)
            .filter(|_| journal.persist_waits && !sensitive_tail && task.resumable())
        else {
            task.invalidate_continuation()?;
            task.checkpoint.take();
            return Ok(());
        };
        // An incoming A2A request can be rejected before it has a queue entry.
        if task.outcome().is_some() {
            return self.persist(task, journal, Value::Null, task.closed_state());
        }
        let continuation = Continuation {
            created: target == Status::Created,
            forwarded: task.resume_after_input.get(),
            remaining: prompt.pending.as_ref().map(|calls| calls.len()),
            approval: prompt.approval.is_some(),
            input_after: task.input_after.borrow().is_some(),
            volatile_response: prompt.approval.as_ref().is_some_and(|(item, hooks)| {
                hooks.has_response() && matches!(item.status.get(), "pending" | "approved")
            }),
        };
        self.persist(
            task,
            journal,
            Value::Null,
            State::Ready {
                signature,
                prompt: Box::new(prompt.checkpoint()),
                continuation: Some(continuation),
            },
        )
    }

    fn persist(
        &self,
        task: &Rc<RegisteredTask>,
        journal: &Journal,
        call: Value,
        state: State,
    ) -> Result<(), SporeError> {
        let checkpoint = self.build_checkpoint(task, journal, call, state)?;
        checkpoint.write()?;
        if task.outcome().is_none() {
            task.checkpoint.replace(Some(Box::new(checkpoint)));
        }
        Ok(())
    }

    fn build_checkpoint(
        &self,
        task: &Rc<RegisteredTask>,
        journal: &Journal,
        call: Value,
        state: State,
    ) -> Result<Checkpoint, SporeError> {
        let t = &task.task;
        let subject = self.stable_subject(&t.initiator).ok_or_else(|| {
            SporeError::new(
                "AgentError",
                "RECOVERY_INITIATOR_UNSUPPORTED",
                "agent",
                "Unstable task initiator",
            )
        })?;
        let chain = self.lineage(task);
        let lineage = chain
            .iter()
            .map(|record| {
                let incoming = self
                    .incoming
                    .iter()
                    .filter(|(_, (id, _))| id == &record.task.id)
                    .map(|((_, _, mid), (_, pos))| (mid.clone(), *pos))
                    .collect();
                Snapshot::capture(record, incoming, Rc::ptr_eq(record, task))
            })
            .collect();
        Ok(Checkpoint {
            ancestors: chain[..chain.len() - 1].iter().map(Rc::downgrade).collect(),
            journal: journal.clone(),
            intent: Intent {
                format: 1,
                owner: t.owner_id.clone(),
                forks: journal.forks.clone(),
                subject: subject.into(),
                call,
                lineage,
                recovered_at: None,
                state,
            },
        })
    }
}

impl Snapshot {
    // All copies of an ancestor carry cumulative counters, never independent deltas.
    fn merge_budget(&mut self, other: &Self) {
        self.elapsed = self.elapsed.max(other.elapsed);
        let size = &mut self.tree;
        size.input_tokens = size.input_tokens.max(other.tree.input_tokens);
        size.output_tokens = size.output_tokens.max(other.tree.output_tokens);
        size.total_tokens = size.total_tokens.max(other.tree.total_tokens);
        size.incomplete |= other.tree.incomplete;
    }

    fn capture(record: &RegisteredTask, incoming: Vec<(String, usize)>, leaf: bool) -> Self {
        let item = &record.task;
        let budget = record.budget.borrow();
        Self {
            remote: RemoteState::capture(record),
            id: item.id.clone(),
            context: item.context_id.clone(),
            concurrency: record.concurrency,
            created: item.created_at,
            started: record.started_at.get(),
            deferred: if leaf {
                record.deferred_reply.borrow().clone()
            } else {
                None
            },
            waiting_for: if leaf {
                record
                    .delegates
                    .borrow()
                    .iter()
                    .filter(|d| d.outcome().is_none())
                    .map(|d| d.task.id.clone())
                    .collect()
            } else {
                Vec::new()
            },
            database_registration: record.database_registration.get(),
            database_revision: record.database_revision.get(),
            submission: if record.submitting() {
                0
            } else {
                record.submission.get()
            },
            executor: record.executor.get().cloned(),
            fork: record.fork.get().cloned(),
            request: item.request.clone(),
            hooks: record.hooks.iter().map(Hook::recovery_id).collect(),
            tools: item.tools.clone(),
            steps: budget.steps,
            tool_calls: budget.tool_calls,
            own: budget.own,
            tree: budget.tree,
            elapsed: budget.elapsed(std::time::Instant::now()),
            // Registration recreates the initial status and input, including media.
            events: record.snapshot().into_iter().skip(2).collect(),
            incoming,
            client_context: record.client_context.get().cloned(),
            upload_digest: record.upload_digest.get().copied(),
            output_modes: record.output_modes.get().cloned().unwrap_or_default(),
            uploads: if leaf {
                Upload::capture(record)
            } else {
                Vec::new()
            },
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Continuation {
    #[serde(default)]
    created: bool,
    #[serde(default)]
    forwarded: Option<Status>,
    remaining: Option<usize>,
    approval: bool,
    #[serde(default)]
    input_after: bool,
    #[serde(default)]
    volatile_response: bool,
}

#[derive(Default, Serialize, Deserialize)]
enum State {
    #[default]
    Pending,
    Ready {
        signature: String,
        prompt: Box<Prompt>,
        #[serde(default)]
        continuation: Option<Continuation>,
    },
    Stopped,
    Retired {
        id: String,
        messages: Vec<String>,
    },
    Failure {
        // The public error event contains diagnostics but omits the JS class of each cause.
        classes: Vec<String>,
    },
    Completed {
        replies: Vec<Arc<llm::Message>>,
    },
    Canceled,
    Expired {
        at: u64,
    },
}

pub(super) struct Checkpoint {
    ancestors: Vec<Weak<RegisteredTask>>,
    journal: Journal,
    intent: Intent,
}

impl Checkpoint {
    fn write(&self) -> Result<(), SporeError> {
        let bytes = serde_json::to_vec(&self.intent).map_err(|_| write_error())?;
        let path = self
            .journal
            .storage
            .path(&self.intent.lineage.last().unwrap().id);
        self.journal
            .storage
            .write(&path, bytes)
            .map_err(|_| write_error())
    }

    fn update(&mut self, task: &RegisteredTask, state: State) -> Result<(), SporeError> {
        self.intent.state = state;
        self.refresh(task)
    }

    fn refresh(&mut self, task: &RegisteredTask) -> Result<(), SporeError> {
        // Each child checkpoint also covers shared budget spent since its last transition.
        for (parent, saved) in self.ancestors.iter().zip(&mut self.intent.lineage) {
            if let Some(parent) = parent.upgrade() {
                let budget = parent.budget.borrow();
                saved.tree = budget.tree;
                saved.elapsed = budget.elapsed(std::time::Instant::now());
            }
        }
        let leaf = self.intent.lineage.last_mut().unwrap();
        *leaf = Snapshot::capture(task, std::mem::take(&mut leaf.incoming), true);
        if !matches!(self.intent.state, State::Ready { .. }) {
            leaf.uploads.clear();
        }
        self.write()
    }
}

impl RegisteredTask {
    fn resumable(&self) -> bool {
        !self.is_input_job.get()
            && (self.upload_digest.get().is_some() || self.input_artifacts.borrow().is_empty())
            && self
                .delegates
                .borrow()
                .iter()
                .all(|d| d.outcome().is_some() || d.checkpoint.borrow().is_some())
            && (self.status() == Status::Created
                || self.resume_after_input.get() == Some(Status::Created)
                || self
                    .caller
                    .get()
                    .is_some_and(|access| access.subject == self.task.initiator))
            && !self
                .snapshot()
                .iter()
                .any(|e| e.meta.kind == "toolCall" && e.data["sensitive"] == true)
    }

    pub(super) fn save_result(&self, batch_complete: bool) -> Result<(), SporeError> {
        let mut slot = self.checkpoint.borrow_mut();
        let Some(cp) = slot.as_mut() else {
            return Ok(());
        };
        let state = if batch_complete
            && self.resumable()
            && let Some(signature) = cp.journal.task_signature(self)
        {
            State::Ready {
                signature,
                prompt: Box::new(self.prompt.borrow().checkpoint()),
                continuation: None,
            }
        } else {
            State::Stopped
        };
        cp.update(self, state)
    }

    pub(super) fn save_cancel_decision(&self, status: &str) -> Result<(), SporeError> {
        if let Some(cp) = self.checkpoint.borrow_mut().as_mut()
            && let Some(remote) = &mut cp.intent.lineage.last_mut().unwrap().remote
        {
            remote.cancel = Some(status.to_owned());
            cp.write()?;
        }
        Ok(())
    }

    pub(super) fn save_generation(&self) -> Result<(), SporeError> {
        // Charge the step before sending. A2A observation continues within this step.
        let mut slot = self.checkpoint.borrow_mut();
        if let Some(cp) = slot.as_mut()
            && let State::Ready {
                prompt,
                continuation,
                ..
            } = &mut cp.intent.state
        {
            if continuation.take().is_some() {
                **prompt = self.prompt.borrow().checkpoint();
            } else if self.database_registration.get() {
                // Truncation may have followed the checkpoint of the previous tool result.
                prompt.internal.clone_from(&self.prompt.borrow().internal);
            }
            cp.refresh(self)?;
        }
        Ok(())
    }

    // A check may have side effects. Keep the in-memory continuation for the next
    // safe point, but do not replay a partially executed chain after a crash.
    pub(super) fn guard_hooks(&self) -> Result<(), SporeError> {
        if let Some(cp) = self.checkpoint.borrow_mut().as_mut()
            && matches!(cp.intent.state, State::Ready { .. })
        {
            let state = std::mem::replace(&mut cp.intent.state, State::Stopped);
            let result = cp.write();
            cp.intent.state = state;
            result?;
        }
        Ok(())
    }

    pub(super) fn invalidate_continuation(&self) -> Result<(), SporeError> {
        if let Some(cp) = self.checkpoint.borrow_mut().as_mut()
            && matches!(cp.intent.state, State::Ready { .. })
        {
            cp.update(self, State::Stopped)?;
        }
        Ok(())
    }

    pub(super) fn save_final(&self) -> Result<(), SporeError> {
        if let Some(cp) = self.checkpoint.borrow_mut().as_mut() {
            cp.update(
                self,
                State::Completed {
                    replies: self.prompt.borrow().replies(),
                },
            )?;
        }
        self.checkpoint.take();
        Ok(())
    }

    pub(super) fn preserve_on_shutdown(&self) {
        if self
            .checkpoint
            .borrow()
            .as_ref()
            .is_some_and(|cp| matches!(cp.intent.state, State::Ready { .. }))
        {
            self.checkpoint.take();
            self.discard_observers();
        }
    }

    fn closed_state(&self) -> State {
        match self.outcome() {
            Some(Outcome::Canceled) => State::Canceled,
            Some(Outcome::Failed(_, error)) => State::Failure {
                classes: error.classes(),
            },
            _ => unreachable!("only cancellation and failure close a task checkpoint"),
        }
    }

    pub(super) fn close_checkpoint(&self) {
        if let Some(mut cp) = self.checkpoint.take()
            && !matches!(cp.intent.state, State::Pending)
            && let Err(error) = cp.update(self, self.closed_state())
        {
            tracing::error!(
                task_id = self.task.id,
                code = %error.code,
                "Cannot close task checkpoint"
            );
        }
    }
}

struct Interrupted {
    journal: Journal,
    owner: String,
    who: String,
    parent: Option<String>,
    depth: usize,
    snapshot: Snapshot,
    active: Option<Value>,
    state: State,
    at: u64,
}

pub(super) fn caller(
    config: &Config,
    initial: &[Instance],
    subject: &str,
) -> Option<crate::access::Access> {
    if let Some(id) = subject.strip_prefix("principal:") {
        return config.access.principal(id);
    }
    if let Some(id) = subject.strip_prefix("agent:") {
        return config
            .agents
            .contains_key(id)
            .then(|| config.access.agent(id));
    }
    let instance = initial
        .iter()
        .find(|i| subject == format!("instance:{}", i.id.0))?;
    Some(config.access.instance(&instance.group_id, instance.id))
}

impl Store {
    pub(super) fn journal_ids(&self) -> Result<BTreeMap<String, Vec<String>>> {
        self.journals
            .iter()
            .filter(|(_, j)| j.forks.is_empty())
            .map(|(owner, j)| Ok((owner.clone(), j.storage.ids()?)))
            .collect()
    }

    fn read_checkpoints(
        &mut self,
        queue: Option<&RecoveryQueue>,
    ) -> Result<BTreeMap<String, Interrupted>> {
        let mut pending = BTreeMap::<String, Interrupted>::new();
        for (owner, journal) in &self.journals {
            if !journal.forks.is_empty() {
                continue;
            }
            let ids = queue
                .map(|q| {
                    q.journal_ids
                        .get(owner)
                        .context("missing journal selection")
                })
                .transpose()?;
            for entry in journal.storage.entries(ids.map(Vec::as_slice))? {
                let (path, bytes) = entry?;
                let mut intent: Intent = serde_json::from_slice(&bytes)
                    .with_context(|| format!("decode tool journal for '{owner}'"))?;
                if let State::Retired { id, messages } = &intent.state {
                    ensure!(
                        intent.format == 1
                            && intent.owner == *owner
                            && !journal.builder
                            && intent.lineage.is_empty()
                            && intent.forks.is_empty()
                            && valid_id(id)
                            && journal.storage.path(id) == path
                            && !messages.is_empty(),
                        "invalid retired A2A task"
                    );
                    let who = self.restore_subject(&intent.subject)?;
                    for mid in messages {
                        ensure!(
                            self.incoming
                                .insert((owner.clone(), who.clone(), mid.clone()), (id.clone(), 0))
                                .is_none(),
                            "duplicate retired A2A message"
                        );
                    }
                    continue;
                }
                let leaf = intent.lineage.last().context("missing interrupted task")?;
                // A stale journal must not revive retired tasks or bypass database admission.
                if let Some(head) = queue.and_then(|q| q.journal.get(&leaf.id)) {
                    if !leaf.database_registration || !head.accepts(&intent, leaf) {
                        continue;
                    }
                } else if intent
                    .lineage
                    .iter()
                    .any(|t| t.database_registration || t.database_revision.is_some())
                {
                    continue;
                }
                let call = &intent.call;
                ensure!(
                    intent.format == 1
                        && intent.owner == *intent.forks.last().map_or(owner, |(id, _)| id)
                        && journal.storage.path(&leaf.id) == path
                        && ((call.is_null() && !matches!(intent.state, State::Pending))
                            || (call["callId"].is_string()
                                && call["name"].is_string()
                                && leaf.events.iter().any(|e| e.meta.kind == "toolCall"
                                    && e.data["callId"] == call["callId"]
                                    && e.data["toolCallId"] == call["toolCallId"]
                                    && e.data["name"] == call["name"]))),
                    "invalid tool journal for '{owner}'"
                );
                let who = self.restore_subject(&intent.subject)?;
                ensure!(
                    journal
                        .creator
                        .as_ref()
                        .is_none_or(|creator| *creator == who),
                    "wrong recovery journal owner"
                );
                let at = intent.recovered_at.unwrap_or_else(now);
                if intent.recovered_at.is_none()
                    && matches!(intent.state, State::Pending | State::Stopped)
                {
                    // An interrupted tool cannot resume. Keep only the upload digest for retries.
                    intent.lineage.last_mut().unwrap().uploads.clear();
                    intent.recovered_at = Some(at);
                    journal.storage.write(&path, serde_json::to_vec(&intent)?)?;
                }
                let owner = &intent.owner;
                let mut journal = journal.clone();
                if !intent.forks.is_empty() {
                    journal.creator = Some(who.clone());
                    journal.forks = intent.forks;
                }
                let mut parent = None;
                let mut chain = intent.lineage.into_iter().enumerate().peekable();
                while let Some((depth, mut snapshot)) = chain.next() {
                    let active = chain.peek().is_none().then(|| intent.call.clone());
                    let state = if active.is_some() {
                        std::mem::take(&mut intent.state)
                    } else {
                        State::Stopped
                    };
                    let id = snapshot.id.clone();
                    if let Some(old) = pending.get_mut(&id) {
                        ensure!(
                            old.owner == *owner
                                && old.journal.root == journal.root
                                && old.journal.forks == journal.forks
                                && old.who == who
                                && old.parent == parent
                                && old.depth == depth,
                            "conflicting task identity"
                        );
                        // Siblings can share ancestors. Prefer the task's own in-flight call.
                        if active.is_none()
                            && (old.active.is_some()
                                || old.snapshot.events.len() >= snapshot.events.len())
                        {
                            old.snapshot.merge_budget(&snapshot);
                            parent = Some(id);
                            continue;
                        }
                        snapshot.merge_budget(&old.snapshot);
                    }
                    pending.insert(
                        id.clone(),
                        Interrupted {
                            journal: journal.clone(),
                            owner: owner.clone(),
                            who: who.clone(),
                            parent,
                            depth,
                            snapshot,
                            active,
                            state,
                            at,
                        },
                    );
                    parent = Some(id);
                }
            }
        }
        Ok(pending)
    }
}

impl Registry {
    pub(crate) fn recover_builder(
        &self,
        agent: Agent,
        caller: &crate::access::Access,
        id: String,
        backend: Backend,
        staging: Option<&mut Store>,
    ) -> Result<String, SporeError> {
        use super::lifecycle::error;
        let mut store = self.store.borrow_mut();
        let creator = caller.initiator();
        let group = store
            .persistent_groups
            .get(creator)
            .ok_or_else(|| error("RECOVERY_INITIATOR_UNSUPPORTED"))?;
        if let Backend::Volume(volume) = &backend {
            volume.ensure_writable().map_err(|_| write_error())?;
        }
        let mut journal = Journal::new(&id, &agent, backend, self);
        if !journal.persist_waits || !journal.signatures.contains_key(&id) {
            return Err(error("RECOVERY_UNSUPPORTED"));
        }
        let source = match &agent.authority {
            crate::access::AgentAuthority::Configured(name) => Some(name.as_str()),
            crate::access::AgentAuthority::Creator(owner) if owner == creator => None,
            _ => return Err(error("AGENT_ACCESS_DENIED")),
        };
        let namespace = serde_json::json!([group, id, source]);
        journal.storage.prefix = format!(
            "recovery/builders/{:x}/",
            Sha256::digest(namespace.to_string())
        );
        journal.builder = true;
        journal.creator = Some(creator.to_owned());

        // Stage the complete tree before exposing any restored work to the running scheduler.
        let publish = staging.is_none();
        let mut local = Store::default();
        let staged = staging.unwrap_or(&mut local);
        staged.notifications = store.notifications.clone();
        staged.wake = store.wake.clone();
        staged
            .persistent_groups
            .insert(creator.to_owned(), group.clone());
        let retention = source.and_then(|name| store.retention.get(name));
        self.register_temporary(staged, agent, caller, None, Some(id.clone()))?;
        staged.journals.insert(id.clone(), journal);
        if let Some(rule) = retention {
            staged.track_tasks(&id, rule.policy);
        }
        if !publish {
            // The async builder checks journal keys against the project database first.
            return Ok(id);
        }
        let result = self
            .restore_tasks(staged, None, |who| (who == creator).then(|| caller.clone()))
            .and_then(|_| store.merge_builder(staged));
        if let Err(cause) = result {
            self.rollback_builder(staged, &id);
            tracing::error!(agent_id = id, error = %cause, "Cannot restore builder tasks");
            return Err(error("RECOVERY_FAILED"));
        }
        store.clean_tasks(now());
        Ok(id)
    }

    pub(super) fn restore_calls(
        &self,
        config: &Config,
        initial: &[Instance],
        queue: Option<&RecoveryQueue>,
    ) -> Result<()> {
        let mut store = self.store.borrow_mut();
        self.restore_tasks(&mut store, queue, |subject| {
            caller(config, initial, subject)
        })?;
        if self.system_database.is_none() {
            store.clean_tasks(now());
        }
        store.link_task_artifacts()
    }

    pub(super) fn restore_tasks(
        &self,
        store: &mut Store,
        queue: Option<&RecoveryQueue>,
        resolve: impl Fn(&str) -> Option<crate::access::Access>,
    ) -> Result<()> {
        let pending = store.read_checkpoints(queue)?;
        let mut blocked = BTreeSet::new();
        // Historical tasks share the same owner index as live ones. Reject ID aliases before indexing either.
        let mut identities = BTreeMap::new();
        for entry in pending.values() {
            let mut parent = &entry.journal.root;
            for (id, fork) in entry.journal.forks.iter().map(|(id, f)| (id, f)).chain(
                entry
                    .snapshot
                    .executor
                    .as_ref()
                    .zip(entry.snapshot.fork.as_ref()),
            ) {
                self.reserve_fork_id(id, entry.journal.builder)?;
                let identity = (parent, &entry.who, fork);
                ensure!(
                    identities
                        .insert(id, identity)
                        .is_none_or(|old| old == identity),
                    "conflicting temporary agent identity"
                );
                parent = id;
            }
            ensure!(
                entry
                    .journal
                    .forks
                    .iter()
                    .all(|(id, _)| !self.agents.contains_key(id)),
                "temporary owner conflicts with configured agent"
            );
            let missing = entry
                .snapshot
                .waiting_for
                .iter()
                .any(|id| !pending.contains_key(id));
            let unknown_send = matches!(entry.state, State::Ready { .. })
                && entry
                    .snapshot
                    .remote
                    .as_ref()
                    .is_some_and(|r| r.observe && r.id.is_none());
            if !missing && !unknown_send && !matches!(entry.state, State::Pending | State::Stopped)
            {
                continue;
            }
            if missing {
                blocked.insert(entry.snapshot.id.clone());
            }
            let mut parent = entry.parent.as_ref();
            while let Some(id) = parent {
                if !blocked.insert(id.clone()) {
                    break;
                }
                parent = pending[id].parent.as_ref();
            }
        }
        let mut pending: Vec<_> = pending.into_values().collect();
        // A parent must exist before we bind its children's inherited limits and delegation.
        pending.sort_by_key(|e| (e.depth, e.snapshot.created));
        for entry in pending {
            let unsafe_child = blocked.contains(&entry.snapshot.id);
            let caller = resolve(&entry.who);
            let head = queue.and_then(|q| q.journal.get(&entry.snapshot.id));
            self.install(store, entry, caller, unsafe_child, head)?;
        }
        store.restore_queue_order();
        store.restore_forwarded_inputs()?;
        Ok(())
    }

    pub(super) fn restore_executor(
        &self,
        store: &mut Store,
        root: &str,
        path_to_owner: &[(String, Rc<Fork>)],
        task: &RegisteredTask,
        caller: &crate::access::Access,
        head: Option<&JournalHead>,
    ) -> Option<Arc<Agent>> {
        let owner = &task.task.owner_id;
        let target = task.executor_id();
        let base = self.live(root).ok()?;
        let mut forks: Vec<(&str, Agent)> = Vec::new();
        let mut ids = BTreeSet::new();
        let path = path_to_owner
            .iter()
            .map(|(id, f)| (id.as_str(), f))
            .chain(task.fork.get().map(|f| (target, f)));
        // Validate the entire path before allocating any of the missing agents.
        for (id, fork) in path {
            let (parent, agent) = forks
                .last()
                .map_or((root, base.as_ref()), |(id, a)| (*id, a));
            if !ids.insert(id)
                || self.agents.contains_key(id)
                || !caller.agent_action(&agent.authority, parent, "fork")
            {
                return None;
            }
            if let Ok(existing) = self.live(id)
                && (!self.allows_target(parent, agent, id, caller.initiator())
                    || Fork::capture(agent, &existing) != *fork)
            {
                return None;
            }
            forks.push((id, fork.restore(agent, id, caller, self)?));
        }
        let agent = forks[..path_to_owner.len()]
            .last()
            .map_or(base.as_ref(), |(_, a)| a);
        let executor = if task.fork.get().is_some() {
            if target == owner || !caller.agent_action(&agent.authority, owner, "delegate") {
                return None;
            }
            &forks.last()?.1
        } else if target == owner {
            agent
        } else {
            let executor = self.agents.get(target)?;
            if !self.may_delegate(owner, agent, target, executor, caller) {
                return None;
            }
            executor.as_ref()
        };
        if head.is_some_and(|h| {
            h.signature != "legacy"
                && Journal::signature(self, target, executor).as_ref() != Some(&h.signature)
        }) || !self.restore_permissions(agent, executor, task, caller)
            || !self.can_restore_forks(&ids)
        {
            return None;
        }
        let mut parent = root;
        for (id, child) in forks {
            if self.live(id).is_err() {
                self.register_temporary(store, child, caller, Some(parent), Some(id.into()))
                    .ok()?;
            }
            parent = id;
        }
        self.live(target).ok()
    }

    pub(super) fn restore_permissions(
        &self,
        agent: &Agent,
        executor: &Agent,
        task: &RegisteredTask,
        caller: &crate::access::Access,
    ) -> bool {
        let owner = &task.task.owner_id;
        let target = task.executor_id();
        if !self.remotes.contains_key(target)
            && !matches!(&executor.tools, tools::Selection::Agent { executor: policy, .. }
                if policy.enforce("model", &executor.model, "run"))
        {
            return false;
        }
        let tools = agent.tools.definitions(caller, &self.tools);
        let available = if target == owner {
            agent.tools.definitions_for(caller, &self.tools, Some(task))
        } else {
            executor
                .tools
                .definitions_for(&agent.tools.access(caller), &self.tools, Some(task))
        };
        task.task.tools.iter().all(|id| {
            tools.iter().any(|(name, _)| name == id)
                && (!executor.tools.contains(id) || available.iter().any(|(name, _)| name == id))
        })
    }

    fn install(
        &self,
        store: &mut Store,
        entry: Interrupted,
        caller: Option<crate::access::Access>,
        unsafe_child: bool,
        head: Option<&JournalHead>,
    ) -> Result<()> {
        let Interrupted {
            journal,
            owner,
            who,
            parent,
            snapshot: s,
            depth: _,
            active,
            state,
            at,
        } = entry;
        ensure!(
            valid_id(&s.id)
                && valid_id(&s.context)
                && s.id != s.context
                && !store.records.contains_key(&s.id)
                && (matches!(s.request.message.as_ref(), llm::Message::Text { role, .. } if role == "user")
                    || matches!(s.request.message.as_ref(), llm::Message::UserParts(_))),
            "invalid task identity"
        );
        ensure!(
            s.events
                .iter()
                .enumerate()
                .all(|(i, e)| e.meta.task_id == s.id
                    && e.meta.context_id == s.context
                    && e.meta.id == format!("e{}-{}", s.id, i + 3)),
            "invalid task events"
        );
        if let Some(record) = store.records.get(&s.context) {
            ensure!(
                matches!(record, Record::Context(c) if c.owner_id == owner && c.initiator == who && c.concurrency == s.concurrency),
                "conflicting task context"
            );
        } else {
            store.insert_context(s.context.clone(), &owner, &who, s.concurrency);
        }
        let agent = self.live(&journal.root)?;
        // A terminal fork may only have historical records, without a live agent.
        if owner != journal.root
            && let Some(rule) = store.retention.get(&journal.root).cloned()
        {
            store.retention.insert(owner.clone(), rule);
        }
        let parent_task = match &parent {
            Some(id) => {
                let Some(Record::Task(record)) = store.records.get(id) else {
                    anyhow::bail!("missing parent task")
                };
                ensure!(
                    s.tools.iter().all(|id| record.task.tools.contains(id))
                        && (!record.task.request.require_approval || s.request.require_approval),
                    "invalid inherited task policy"
                );
                Some(record.clone())
            }
            None => None,
        };
        let inherited = parent_task.as_ref().map_or(agent.limits, |p| p.limits());
        let limits = inherited.tightened(&s.request.limits);
        let target = s.executor.as_deref().unwrap_or(&owner);
        let executor = self.agents.get(target).filter(|_| s.fork.is_none());
        let mut effective = limits.unwrap_or(inherited);
        if target != owner
            && !matches!(state, State::Ready { .. })
            && let Some(agent) = executor
        {
            effective = effective.for_executor(agent.limits);
        }
        // The journal can select current bindings, never supply executable handlers.
        let mut hooks = Vec::new();
        if !s.hooks.is_empty() {
            let allowed: BTreeMap<_, _> = agent
                .task_hooks
                .iter()
                .map(|hook| (hook.recovery_id(), hook))
                .collect();
            for id in &s.hooks {
                if let Some(&hook) = allowed.get(id) {
                    hooks.push(hook.clone());
                }
            }
        }
        let hooks_match = hooks.len() == s.hooks.len();
        let task = Rc::new(RegisteredTask::new(
            Task {
                limits: effective,
                id: s.id.clone(),
                owner_id: owner.clone(),
                initiator: who.clone(),
                context_id: s.context,
                parent_id: parent,
                created_at: s.created,
                request: s.request,
                tools: s.tools,
            },
            s.concurrency,
            hooks,
        ));
        if journal.creator.is_some() {
            let _ = task.authority.set(agent.authority.clone());
        }
        if let Some(fork) = s.fork {
            ensure!(s.executor.is_some(), "missing fork executor");
            let _ = task.fork.set(fork);
        }
        if let Some(remote) = s.remote {
            ensure!(
                s.started.is_some() && s.executor.is_some() && s.steps > 0,
                "invalid A2A checkpoint"
            );
            remote.restore(
                &task,
                match state {
                    State::Canceled => Some(Status::Canceled),
                    State::Completed { .. } => Some(Status::Completed),
                    _ => None,
                },
            )?;
        }
        task.started_at.set(s.started);
        ensure!(s.submission < u64::MAX, "invalid submission sequence");
        task.database_registration
            .set(s.database_registration && self.system_database.is_some());
        task.database_revision.set(s.database_revision);
        task.submission.set(s.submission);
        if let Some(id) = &s.executor {
            let _ = task.executor.set(id.clone());
        }
        {
            let mut budget = task.budget.borrow_mut();
            *budget = agent::limits::Budget::restored(s.elapsed);
            budget.steps = s.steps;
            budget.tool_calls = s.tool_calls;
            budget.own = s.own;
            budget.tree = s.tree;
        }
        task.restore_events(s.events)?;
        if let Some(head) = head
            && task.database_revision.get().is_none()
            && !super::persistence::TaskRevision::current(&task)
                .is_ok_and(|r| r.matches(head.revision, head.status, head.last_seq))
        {
            return Ok(());
        }
        for (mid, pos) in s.incoming.iter().cloned() {
            ensure!(
                task.at(pos).is_some_and(
                    |e| e.meta.kind == "message" && e.data["message"]["role"] == "user"
                ) && store
                    .incoming
                    .insert((owner.clone(), who.clone(), mid), (s.id.clone(), pos))
                    .is_none(),
                "invalid A2A message in tool journal"
            );
        }
        if s.client_context.is_some() || s.upload_digest.is_some() || !s.output_modes.is_empty() {
            ensure!(
                task.task.parent_id.is_none() && s.incoming.iter().any(|(_, pos)| *pos == 1),
                "missing A2A message owner"
            );
        }
        if let Some(alias) = s.client_context {
            ensure!(
                super::a2a::client_context(&alias)
                    && store
                        .client_contexts
                        .entry((owner.clone(), who.clone(), alias.clone()))
                        .or_insert_with(|| task.task.context_id.clone())
                        == &task.task.context_id,
                "invalid A2A client context"
            );
            let _ = task.client_context.set(alias);
        }
        if !s.output_modes.is_empty() {
            ensure!(
                s.output_modes
                    .iter()
                    .all(|m| super::a2a::files::media_type(m)),
                "invalid A2A output modes"
            );
            let _ = task.output_modes.set(s.output_modes);
        }
        if let Some(digest) = s.upload_digest {
            let _ = task.upload_digest.set(digest);
        }
        if matches!(state, State::Ready { .. }) {
            ensure!(
                Upload::digest(&s.uploads) == s.upload_digest
                    && s.uploads.iter().all(|f| valid_id(&f.id)
                        && super::a2a::files::filename(&f.name)
                        && super::a2a::files::media_type(&f.mime_type)),
                "invalid A2A uploads"
            );
            store.attach_uploads(&task, &agent, s.uploads)?;
        }
        match state {
            State::Retired { .. } => unreachable!("retired tasks have no snapshots"),
            State::Pending => task.restore_failure(active, at),
            // Older checkpoints predate the final error and status events.
            State::Expired { at } => task.restore_expired(at),
            State::Failure { classes } => {
                let last = task.at(task.len() - 1).context("missing task status")?;
                let failure = task.at(task.len() - 2).context("missing task failure")?;
                ensure!(
                    last.meta.kind == "status"
                        && failure.meta.kind == "error"
                        && failure.data["fatal"] == true
                        && failure.meta.timestamp == last.meta.timestamp,
                    "invalid terminal task events"
                );
                let status = match last.data["status"].as_str() {
                    Some("failed") => Status::Failed,
                    Some("rejected") => Status::Rejected,
                    Some("expired") => Status::Expired,
                    _ => anyhow::bail!("invalid terminal task status"),
                };
                let error = SporeError::restore(&failure.data["error"], &classes)?;
                task.restore_outcome(Outcome::Failed(status, error));
            }
            State::Stopped => task.restore_failure(None, at),
            State::Canceled => {
                ensure!(
                    task.at(task.len() - 1)
                        .is_some_and(|e| e.data["status"] == "canceled"),
                    "missing cancellation"
                );
                task.restore_outcome(Outcome::Canceled);
            }
            State::Completed { replies } => {
                let event = task.at(task.len() - 1).context("missing final")?;
                ensure!(
                    event.meta.kind == "final" && event.data["message"]["role"] == "assistant",
                    "invalid final"
                );
                let text = event.data["message"]["content"]
                    .as_str()
                    .context("missing final content")?;
                task.prompt.borrow_mut().restore_completed(
                    task.task.request.message.clone(),
                    replies,
                    text,
                );
                task.restore_outcome(Outcome::Completed(event));
            }
            State::Ready {
                signature,
                prompt,
                continuation,
            } => {
                let call = active.context("missing checkpoint payload")?;
                let created = continuation.is_some_and(|c| c.created);
                let forwarded = continuation.and_then(|c| c.forwarded);
                ensure!(
                    (if created || forwarded == Some(Status::Created) {
                        s.executor.is_none()
                            && s.started.is_none()
                            && s.submission == 0
                            && (!created
                                || task.len() == 2
                                || task
                                    .at(task.len() - 1)
                                    .is_some_and(|e| e.data["status"] == "created"))
                            && s.incoming.is_empty()
                    } else {
                        s.executor.is_some()
                    }) && (continuation.is_some() || s.started.is_some())
                        && (if call.is_null() {
                            continuation.is_some()
                                || (task.remote_observe.get()
                                    && task.snapshot().iter().any(|e| e.meta.kind == "a2aSend"))
                                || task
                                    .at(task.len() - 1)
                                    .is_some_and(|e| e.meta.kind == "modelStart")
                        } else {
                            continuation.is_none()
                                && prompt.can_resume(&call)
                                && task.snapshot().iter().any(|e| {
                                    e.meta.kind == "toolResult"
                                        && e.data["callId"] == call["callId"]
                                        && e.data["toolCallId"] == call["toolCallId"]
                                })
                        }),
                    "invalid tool checkpoint"
                );
                if task.remote_observe.get() && task.remote_id.get().is_none() {
                    let mut cp = store.build_checkpoint(&task, &journal, call, State::Stopped)?;
                    task.fail(Status::Failed, super::lifecycle::error("A2A_SEND_UNKNOWN"));
                    cp.update(&task, task.closed_state())?;
                    store.insert_task(task);
                    return Ok(());
                }
                if continuation.is_none() {
                    store.restore_usage(&task);
                }
                let admission = caller.and_then(|caller| {
                    if !hooks_match
                        || limits.is_none()
                        || (task.remote_endpoint.get().is_some()
                            && !self.remotes.contains_key(target))
                        || (continuation.is_none()
                            && self.remotes.contains_key(target)
                            && !task.remote_observe.get())
                        || continuation
                            .is_some_and(|c| !journal.persist_waits || c.volatile_response)
                        || unsafe_child
                        || parent_task.as_ref().is_some_and(|p| p.outcome().is_some())
                        || journal.task_signature(&task).as_ref() != Some(&signature)
                        || !caller.agent_action(&agent.authority, &owner, "view")
                        || !caller.agent_action(&agent.authority, &owner, "run")
                    {
                        return None;
                    }
                    let executor = self.restore_executor(
                        store,
                        &journal.root,
                        &journal.forks,
                        &task,
                        &caller,
                        head,
                    )?;
                    Some((caller, executor))
                });
                if admission.is_none() && task.database_registration.get() {
                    // A change of rights must not overwrite the last safe checkpoint.
                    return Ok(());
                }
                let mut cp = store.build_checkpoint(&task, &journal, call, State::Stopped)?;
                if let Some((caller, executor)) = admission {
                    let access = if target == owner {
                        caller.clone()
                    } else {
                        let access = self.live(&owner)?.tools.access(&caller);
                        store.attach_delegate(
                            &task,
                            effective.for_executor(executor.limits),
                            access.clone(),
                        )?;
                        access
                    };
                    task.remote_live
                        .set(task.remote_id.get().is_some() && s.deferred.is_none());
                    task.bind_transitions(&executor, &access, &store.notifications);
                    cp.intent.state = State::Ready {
                        signature,
                        prompt: Box::new(prompt.checkpoint()),
                        continuation,
                    };
                    task.prompt.replace(*prompt);
                    task.checkpoint.replace(Some(Box::new(cp)));
                    if created {
                        store.insert_task(task);
                        return Ok(());
                    }
                    if s.executor.is_some() {
                        let _ = task.caller.set(caller);
                    }
                    if let Some(saved) = continuation {
                        if let Some(reply) = s.deferred {
                            ensure!(
                                s.started.is_some()
                                    && saved.remaining.is_none()
                                    && agent::final_reply(reply.clone(), String::new()).is_some(),
                                "invalid pending final reply"
                            );
                            task.deferred_reply.replace(Some(reply));
                        }
                        task.resume_after_input.set(forwarded);
                        task.restore_phase(saved.remaining, saved.approval)?;
                        if saved.approval || saved.input_after {
                            task.restore_tool_observers(
                                &executor,
                                &access,
                                &self.tools,
                                &store.notifications,
                                saved.input_after,
                            )?;
                        }
                    } else {
                        if store.check_event_space(&task, 1).is_err() {
                            store.insert_task(task);
                            return Ok(());
                        }
                        task.restore_generation();
                    }
                    if s.started.is_some() {
                        task.restore_observers(&executor, &access, &store.notifications);
                    }
                    if s.executor.is_some() {
                        store.enqueue(&task);
                    }
                    if !task.database_registration.get()
                        && task
                            .wait_deadline
                            .get()
                            .is_some_and(|deadline| deadline <= tokio::time::Instant::now())
                        && let Err(error) =
                            store.transition(&task, Command::Expire(task.phase_id.get()))
                        && task.outcome().is_none()
                    {
                        return Err(error.into());
                    }
                } else {
                    // A known refusal must not block ancestors as an interrupted call on the next boot.
                    task.restore_failure(None, at);
                    cp.update(&task, task.closed_state())?;
                }
            }
        }
        store.insert_task(task);
        Ok(())
    }
}
