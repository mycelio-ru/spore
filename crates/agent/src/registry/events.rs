mod input;
pub(super) use input::{Forward, InputWrite};

use super::store::Store;
use crate::{Event, Metadata, Status, Task};
use crate::{execution::ExecutionContext, registry::errors::AgentError};
use serde_json::{Value, json};
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::VecDeque,
    rc::Rc,
    sync::{Arc, Mutex, Weak},
    time::SystemTime,
};
use tokio::sync::watch;

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub enum Outcome {
    Completed(Arc<Event>),
    Failed(Status, AgentError),
    Canceled,
}

pub(super) struct Finish {
    pub events: Vec<Arc<Event>>,
    pub outcome: Outcome,
}

const LIVE_CAPACITY: usize = 64;
// Each fragment precedes the journal entry at the recorded position.
type Fragments = Mutex<VecDeque<(usize, Arc<Event>)>>;

pub enum Subscription {
    Live(LiveSubscription),
    Archive {
        task: String,
        position: i64,
        end: i64,
    },
}

pub struct LiveSubscription {
    position: usize,
    seen: u64,
    fragments: Arc<Fragments>,
}

pub struct ApprovalInfo {
    pub event: Arc<Event>,
    pub private: Option<Arc<Value>>,
}

pub struct Approval {
    pub event: Arc<Event>,
    private: Option<Arc<Value>>,
    pub status: Cell<&'static str>,
    consumed: Cell<bool>,
}

impl Approval {
    pub(super) fn from_history(events: &[Arc<Event>]) -> crate::Result<Vec<Rc<Self>>> {
        let mut approvals = Vec::new();
        for event in events {
            match event.meta.kind.as_str() {
                "approvalRequired" => approvals.push(Rc::new(Approval {
                    event: event.clone(),
                    private: None,
                    status: Cell::new("pending"),
                    consumed: Cell::new(true),
                })),
                "approvalGranted" | "approvalRejected" | "approvalExpired" => {
                    let Some(item) = approvals.last() else {
                        return Err(crate::Error::Approval);
                    };
                    if !(item.status.get() == "pending"
                        && item.event.data["approvalId"] == event.data["approvalId"]
                        && item.event.data["callId"] == event.data["callId"])
                    {
                        return Err(crate::Error::ApprovalDecision);
                    };
                    item.status.set(match event.meta.kind.as_str() {
                        "approvalGranted" => "approved",
                        "approvalRejected" => "rejected",
                        _ => "expired",
                    });
                }
                "status"
                    if matches!(
                        event.data["status"].as_str(),
                        Some("canceled" | "failed" | "rejected" | "expired")
                    ) =>
                {
                    if let Some(item) = approvals.last()
                        && item.status.get() == "pending"
                    {
                        item.status.set("canceled");
                    }
                }
                _ => {}
            }
        }
        Ok(approvals)
    }

    pub fn details(&self) -> &Value {
        self.private.as_deref().unwrap_or(&self.event.data)
    }

    pub fn consume(&self, tool: &str, arguments: &Value) -> bool {
        self.status.get() == "approved"
            && self.event.data["name"] == tool
            && self.details()["arguments"] == *arguments
            && !self.consumed.replace(true)
    }
}

pub struct RegisteredTask {
    pub(super) memory: RefCell<Option<crate::memory::Attachment>>,
    pub input_artifacts: RefCell<Vec<super::artifacts::Attachment>>,
    pub artifact_recipient: OnceCell<String>,
    pub(super) upload_digest: OnceCell<[u8; 32]>,
    pub(super) client_context: OnceCell<String>,
    pub output_modes: OnceCell<Vec<String>>,
    pub(super) download_tickets: Rc<RefCell<super::a2a::files::Tickets>>,
    pub approvals: RefCell<Vec<Rc<Approval>>>,
    phase: Cell<Status>,
    pub phase_id: Cell<usize>,
    last_wait: Cell<Option<(usize, Status)>>,
    pub started_at: Cell<Option<u64>>,
    pub(super) database_registration: Cell<bool>,
    pub(super) database_write: Cell<Option<uuid::Uuid>>,
    pub(super) unconfirmed_call: RefCell<Option<super::persistence::UnconfirmedCall>>,
    pub(super) database_revision: Cell<Option<super::persistence::TaskRevision>>,
    pub(super) changing: Cell<bool>,
    pub(super) starting: Cell<bool>,
    pub(super) finishing: Cell<bool>,
    pub(super) pending_failure: Cell<Option<Box<AgentError>>>,
    pub(super) usage_write: OnceCell<tokio::sync::Mutex<()>>,
    pub(super) submission: Cell<u64>,
    pub executor: OnceCell<String>,
    pub(super) fork: OnceCell<Rc<super::recovery::Fork>>,
    pub remote_id: OnceCell<String>,
    pub(super) remote_live: Cell<bool>,
    pub(super) remote_endpoint: OnceCell<String>,
    pub(super) remote_observe: Cell<bool>,
    pub(super) remote_question: RefCell<Option<String>>,
    pub cancel_status: Cell<Option<&'static str>>,
    pub remote_context_id: OnceCell<String>,
    pub(super) delegation: OnceCell<(crate::limits::Limits, crate::access::Access)>,
    pub caller: OnceCell<crate::access::Access>,
    pub(super) execution: RefCell<Option<ExecutionContext>>,
    pub(super) prompt: RefCell<super::prompt::Prompt>,
    pub(super) checkpoint: RefCell<Option<Box<super::recovery::Checkpoint>>>,
    pub(super) generation: Cell<Option<(usize, std::time::Instant)>>,
    pub(super) active_tool: RefCell<Option<Value>>,
    pub(super) transitions: RefCell<Option<Box<super::hooks::Transitions>>>,
    pub(super) run_after: Cell<Option<Box<crate::hooks::Observers>>>,
    pub(super) step_after: Cell<Option<crate::hooks::Observers>>,
    pub(super) input_after: RefCell<Option<crate::hooks::Observers>>,
    pub(super) deferred_reply: RefCell<Option<Value>>,
    pub(super) delegates: RefCell<Vec<Rc<RegisteredTask>>>,
    forwarded: RefCell<VecDeque<Rc<RegisteredTask>>>,
    pub(super) is_input_job: Cell<bool>,
    pub(super) input_job: Cell<Option<Rc<RegisteredTask>>>,
    pub(super) resume_after_input: Cell<Option<Status>>,
    pub pause_requested: Cell<bool>,
    pub(super) wait_deadline: Cell<Option<tokio::time::Instant>>,
    outcome: OnceCell<Outcome>,
    pub authority: OnceCell<crate::access::AgentAuthority>,
    pub task: Task,
    pub hooks: Vec<crate::hooks::Hook>,
    pub concurrency: crate::Concurrency,
    pub window: RefCell<Option<Value>>,
    pub budget: RefCell<crate::limits::Budget>,
    events: RefCell<Vec<Arc<Event>>>,
    fragments: RefCell<Weak<Fragments>>,
    published: Cell<u64>,
    worker_seen: OnceCell<watch::Sender<u64>>,
    pub(super) changed: watch::Sender<()>,
}

impl RegisteredTask {
    pub fn new(
        task: Task,
        concurrency: crate::Concurrency,
        hooks: Vec<crate::hooks::Hook>,
    ) -> Self {
        let record = Self {
            memory: RefCell::default(),
            input_artifacts: RefCell::default(),
            artifact_recipient: OnceCell::new(),
            upload_digest: OnceCell::new(),
            client_context: OnceCell::new(),
            output_modes: OnceCell::new(),
            download_tickets: Default::default(),
            approvals: RefCell::default(),
            phase: Cell::new(Status::Created),
            phase_id: Cell::new(1),
            last_wait: Cell::new(None),
            started_at: Cell::new(None),
            database_registration: Cell::new(false),
            database_write: Cell::new(None),
            unconfirmed_call: RefCell::default(),
            database_revision: Cell::new(None),
            changing: Cell::new(false),
            starting: Cell::new(false),
            finishing: Cell::new(false),
            pending_failure: Cell::default(),
            usage_write: OnceCell::new(),
            submission: Cell::new(0),
            executor: OnceCell::new(),
            fork: OnceCell::new(),
            remote_id: OnceCell::new(),
            remote_live: Cell::new(false),
            remote_endpoint: OnceCell::new(),
            remote_observe: Cell::new(false),
            remote_question: RefCell::default(),
            cancel_status: Cell::new(None),
            remote_context_id: OnceCell::new(),
            delegation: OnceCell::new(),
            caller: OnceCell::new(),
            execution: RefCell::new(None),
            prompt: Default::default(),
            checkpoint: RefCell::default(),
            generation: Cell::new(None),
            active_tool: RefCell::default(),
            transitions: RefCell::default(),
            run_after: Cell::default(),
            step_after: Cell::default(),
            input_after: RefCell::default(),
            deferred_reply: RefCell::default(),
            delegates: RefCell::default(),
            forwarded: RefCell::default(),
            is_input_job: Cell::new(false),
            input_job: Cell::new(None),
            resume_after_input: Cell::new(None),
            pause_requested: Cell::new(false),
            wait_deadline: Cell::new(None),
            task,
            hooks,
            concurrency,
            authority: OnceCell::new(),
            window: Default::default(),
            budget: Default::default(),
            outcome: OnceCell::new(),
            events: RefCell::new(Vec::new()),
            fragments: Default::default(),
            published: Cell::new(0),
            worker_seen: OnceCell::new(),
            changed: watch::channel(()).0,
        };
        let at = record.task.created_at;
        record.append("status", json!({"status":Status::Created.as_str()}), at);
        let input = Event::input(&record.task.request.message, record.meta("message", at));
        record.push(input);
        record
    }

    pub fn can_access(&self, caller: &crate::access::Access, action: &str) -> bool {
        let id = &self.task.owner_id;
        caller.owns(&self.task.initiator, id, action)
            && match self.authority.get() {
                Some(authority) => caller.agent_action(authority, id, action),
                None => caller.enforce("agent", id, action),
            }
    }

    pub async fn wait_visible(&self, caller: &crate::access::Access) -> Result<(), AgentError> {
        if !self.can_access(caller, "view") {
            return Err(crate::registry::errors::denied());
        }
        tokio::select! {
            biased;
            _ = self.view_revoked(caller) => Err(crate::registry::errors::denied()),
            _ = self.wait() => Ok(()),
        }
    }

    pub async fn view_revoked(&self, caller: &crate::access::Access) {
        use crate::access::AgentAuthority;
        match self.authority.get() {
            Some(AgentAuthority::Creator(_)) => std::future::pending().await,
            Some(AgentAuthority::Configured(source)) => caller.view_revoked(source).await,
            None => caller.view_revoked(&self.task.owner_id).await,
        }
    }

    pub(super) fn meta(&self, kind: &str, timestamp: u64) -> Metadata {
        self.meta_at(kind, timestamp, self.len() + 1)
    }

    pub(super) fn meta_at(&self, kind: &str, timestamp: u64, seq: usize) -> Metadata {
        Metadata {
            id: format!("e{}-{seq}", self.task.id),
            kind: kind.into(),
            timestamp,
            agent_id: self.executor_id().to_owned(),
            context_id: self.task.context_id.clone(),
            task_id: self.task.id.clone(),
        }
    }

    fn push(&self, event: Event) -> Arc<Event> {
        let event = Arc::new(event);
        self.events.borrow_mut().push(event.clone());
        event
    }

    fn append(&self, kind: &str, data: Value, at: u64) -> Arc<Event> {
        self.push(Event {
            meta: self.meta(kind, at),
            data,
            attachments: Vec::new(),
        })
    }

    pub fn approval(&self, id: &str) -> Option<Rc<Approval>> {
        self.approvals
            .borrow()
            .iter()
            .find(|item| item.event.data["approvalId"] == id)
            .cloned()
    }

    pub fn approval_info(
        &self,
        caller: &crate::access::Access,
        id: Option<&str>,
    ) -> Vec<ApprovalInfo> {
        self.approvals
            .borrow()
            .iter()
            .filter(|item| id.is_none_or(|id| item.event.data["approvalId"] == id))
            .map(|item| ApprovalInfo {
                event: item.event.clone(),
                private: item
                    .private
                    .as_ref()
                    .filter(|_| self.can_access(caller, "approve"))
                    .cloned(),
            })
            .collect()
    }

    pub fn accepts_event(&self, kind: &str) -> bool {
        !crate::reserved(kind) && !kind.trim().is_empty() && self.outcome().is_none()
    }

    pub(super) fn publish_events(&self, events: Vec<Arc<Event>>) {
        self.events.borrow_mut().extend(events);
        self.changed.send_replace(());
    }

    pub(super) fn record(&self, kind: &str, data: Value) {
        self.append(kind, data, now());
        self.changed.send_replace(());
    }

    pub fn property(&self, name: &str) -> Option<Value> {
        match name {
            "contextId" => Some(self.task.context_id.clone().into()),
            "parentId" => self.task.parent_id.clone().map(Value::from),
            "createdAt" => Some(self.task.created_at.into()),
            "metadata" => Some(self.task.request.metadata.clone()),
            "priority" => Some(self.task.request.priority.into()),
            "detached" => Some(self.task.request.detached.into()),
            "status" => Some(self.status().as_str().into()),
            "cancelStatus" => self.cancel_status.get().map(Value::from),
            "executorId" => self.executor.get().cloned().map(Value::from),
            "remoteId" => self.remote_id.get().cloned().map(Value::from),
            "remoteContextId" => self.remote_context_id.get().cloned().map(Value::from),
            "startedAt" => self.started_at.get().map(Value::from),
            "finishedAt" => self.finished_at().map(Value::from),
            "usage" => Some(self.usage()),
            "limits" => Some(json!(self.limits())),
            _ => None,
        }
    }

    pub(super) fn is_scratch(&self, id: &str) -> bool {
        matches!(
            self.memory.borrow().as_ref(),
            Some(crate::memory::Attachment::Local(data)) if data.id == id
        )
    }

    pub fn outcome(&self) -> Option<&Outcome> {
        self.outcome.get()
    }

    pub(super) fn check_recipient(&self, target: &str) -> Result<(), AgentError> {
        if self.memory.borrow().is_some() {
            return Err(crate::registry::errors::denied());
        }
        if !self.input_artifacts.borrow().is_empty()
            && self.artifact_recipient.get().is_none_or(|id| id != target)
        {
            return Err(super::artifacts::error("ARTIFACT_REMOTE_UNSUPPORTED"));
        }
        Ok(())
    }

    pub(super) fn check_phase(&self, phase: usize) -> Result<(), AgentError> {
        if self.status() != Status::Working || phase != self.phase_id.get() {
            return Err(invalid_state());
        }
        Ok(())
    }

    pub fn usage(&self) -> Value {
        let budget = self.budget.borrow();
        let mut value = json!(budget.own);
        value["tree"] = json!(budget.tree);
        value["steps"] = budget.steps.into();
        value["toolCalls"] = budget.tool_calls.into();
        value
    }

    pub(super) fn take_run_observers(&self) -> Option<crate::hooks::Observers> {
        let outcome = self.outcome()?;
        let mut observers = *self.run_after.take()?;
        let error = match outcome {
            Outcome::Completed(_) => None,
            Outcome::Failed(_, error) => Some(error.code.as_ref()),
            Outcome::Canceled => Some("RUN_CANCELLED"),
        };
        observers.run_outcome(self.status().as_str(), self.usage(), error);
        Some(observers)
    }

    fn notify_terminal(&self) {
        self.memory.take();
        self.input_artifacts.take();
        self.remote_live.set(false);
        if self.cancel_status.get() == Some("pending") {
            self.cancel_status.set(Some(match self.status() {
                Status::Canceled => "confirmed",
                Status::Completed | Status::Rejected => "rejected",
                _ => "unknown",
            }));
        }
        self.delegates.take();
        self.forwarded.take();
        self.input_job.take();
        self.transitions.take();
        // Waiting tasks have no runner to dispatch observers after their terminal transition.
        let deferred = self.deferred_reply.take().is_some();
        if self.phase.get() != Status::Working || deferred {
            drop(self.take_run_observers());
        }
        self.changed.send_replace(());
    }

    fn stop_execution(&self) {
        self.pause_requested.set(false);
        if let Some(scope) = self.execution.take() {
            scope.cancel();
        }
    }

    fn interrupt_tool(&self) -> Option<Value> {
        if let Some(item) = self.approvals.borrow().last()
            && item.status.get() == "pending"
        {
            item.status.set("canceled");
        }
        self.input_after.take();
        self.active_tool.take()
    }

    pub(super) fn cancel(&self) -> bool {
        if self.finishing.get() || self.outcome().is_some() {
            return false;
        }
        self.publish_finish(self.prepare_cancel(None))
    }

    pub(super) fn prepare_cancel(&self, code: Option<&str>) -> Finish {
        let at = now();
        let mut events = Vec::with_capacity(2);
        if let Some(data) = self.active_tool.borrow().as_ref() {
            events.push(Arc::new(Event {
                meta: self.meta("toolResultUnknown", at),
                data: data.clone(),
                attachments: Vec::new(),
            }));
        }
        let mut data = json!({"status":Status::Canceled.as_str()});
        if let Some(code) = code {
            data["code"] = code.into();
        }
        events.push(Arc::new(Event {
            meta: self.meta_at("status", at, self.len() + events.len() + 1),
            data,
            attachments: Vec::new(),
        }));
        Finish {
            events,
            outcome: Outcome::Canceled,
        }
    }

    pub(super) fn fail(&self, status: Status, error: AgentError) -> bool {
        self.fail_at(status, error, now())
    }

    pub(super) fn restore_events(&self, events: Vec<Arc<Event>>) -> crate::Result<()> {
        let approvals = Approval::from_history(&events)?;
        self.approvals.borrow_mut().extend(approvals);
        self.events.borrow_mut().extend(events);
        Ok(())
    }

    pub(super) fn restore_generation(&self) {
        self.phase.set(Status::Submitted);
        self.record("status", json!({"status":"submitted"}));
        self.phase_id.set(self.len());
    }

    pub(super) fn restore_phase(
        &self,
        remaining: Option<usize>,
        approval: bool,
    ) -> crate::Result<()> {
        let position = self
            .events
            .borrow()
            .iter()
            .rposition(|e| e.meta.kind != "artifact" && crate::reserved(&e.meta.kind))
            .ok_or(crate::Error::Continuation)?;
        let last = self.at(position).ok_or(crate::Error::Continuation)?;
        let phase = match last.meta.kind.as_str() {
            "inputRequired" => Status::InputRequired,
            "approvalRequired" => Status::ApprovalRequired,
            "status" if last.data["status"] == "paused" => Status::Paused,
            "status" if last.data["status"] == "submitted" => Status::Submitted,
            "toolResult" if remaining.is_some() && self.database_registration.get() => {
                Status::Working
            }
            _ if self.active_tool.borrow().is_some()
                || self.deferred_reply.borrow().is_some()
                || self.remote_observe.get() =>
            {
                Status::Working
            }
            _ => return Err(crate::Error::ContinuationStatus),
        };
        let local = self.resume_after_input.get().unwrap_or(phase);
        let mut prompt = self.prompt.borrow_mut();
        if let Some(count) = remaining {
            prompt.restore_pending(
                count,
                (local == Status::InputRequired).then_some(&last.data),
            )?;
        }
        if approval {
            let item = self
                .approvals
                .borrow()
                .last()
                .cloned()
                .ok_or(crate::Error::Approval)?;
            let call = prompt
                .pending
                .as_ref()
                .and_then(|calls| calls.as_slice().first())
                .ok_or(crate::Error::ApprovedCall)?;
            let data = &item.event.data;
            if !(data["sensitive"] != true
                && data["name"] == call.name
                && data["toolCallId"] == call.id
                && data["arguments"].as_object() == Some(&call.arguments)
                && ((phase == Status::ApprovalRequired && Arc::ptr_eq(&item.event, &last))
                    || (matches!(local, Status::Submitted | Status::Paused)
                        && item.status.get() != "pending")))
            {
                return Err(crate::Error::ApprovalCheckpoint);
            };
            item.consumed.set(false);
            prompt.approval = Some((item, Default::default()));
        }
        let question = matches!(phase, Status::InputRequired | Status::ApprovalRequired);
        if let Some(resume) = self.resume_after_input.get() {
            if !(self.task.parent_id.is_none()
                && phase == Status::InputRequired
                && last.data["sourceTaskId"].is_string()
                && matches!(
                    resume,
                    Status::Created | Status::Paused | Status::Submitted | Status::Working
                )
                && (resume != Status::Working || self.deferred_reply.borrow().is_some()))
            {
                return Err(crate::Error::ForwardedInput);
            };
        } else if question {
            if !((remaining.is_some()
                || (phase == Status::InputRequired
                    && self.remote_question.borrow().is_some()
                    && self.remote_id.get().is_some()))
                && approval == (phase == Status::ApprovalRequired))
            {
                return Err(crate::Error::PendingTool);
            };
            let expires = last.data["expiresAt"]
                .as_u64()
                .ok_or(crate::Error::WaitDeadline)?;
            if !(expires >= last.meta.timestamp
                && expires - last.meta.timestamp <= u64::from(u32::MAX))
            {
                return Err(crate::Error::InvalidDeadline);
            };
            let delay = expires.saturating_sub(now()).min(u64::from(u32::MAX));
            self.wait_deadline.set(Some(
                tokio::time::Instant::now() + std::time::Duration::from_millis(delay),
            ));
        }
        self.phase.set(phase);
        self.phase_id.set(position + 1 - usize::from(question));
        if phase.waiting() {
            self.last_wait.set(Some((position + 1, phase)));
        }
        Ok(())
    }

    pub(super) fn restore_outcome(&self, outcome: Outcome) {
        assert!(self.outcome.set(outcome).is_ok());
    }

    pub(super) fn restore_expired(&self, at: u64) {
        self.fail_at(
            Status::Expired,
            AgentError::new(
                crate::registry::errors::Kind::Agent,
                "TASK_EXPIRED",
                "agent",
                "TASK_EXPIRED",
            ),
            at,
        );
    }

    pub(super) fn restore_failure(&self, active: Option<Value>, at: u64) {
        self.phase.set(Status::Working);
        let error = if let Some(data) = active {
            self.active_tool.replace(Some(data));
            unknown_tool_result()
        } else {
            AgentError::new(
                crate::registry::errors::Kind::Agent,
                "RECOVERY_FAILED",
                "agent",
                "No safe checkpoint for this task",
            )
        };
        self.fail_at(Status::Failed, error, at);
    }

    pub(super) fn prepare_finish(
        &self,
        reply: Result<Value, AgentError>,
        failure: Status,
        at: u64,
    ) -> Option<Finish> {
        if self.finishing.get() {
            return None;
        }
        self.plan_finish(reply, failure, at)
    }

    // The durable stop queue already owns the reservation.
    pub(super) fn plan_finish(
        &self,
        reply: Result<Value, AgentError>,
        failure: Status,
        at: u64,
    ) -> Option<Finish> {
        if self.outcome().is_some() {
            return None;
        }
        let mut events = Vec::with_capacity(3);
        let mut push = |kind: &str, data: Value| {
            let event = Arc::new(Event {
                meta: self.meta_at(kind, at, self.len() + events.len() + 1),
                data,
                attachments: Vec::new(),
            });
            events.push(event.clone());
            event
        };
        let outcome = match reply {
            Ok(reply) => {
                let id = self.meta("message", at).id;
                let result = crate::final_reply(reply, format!("m{id}"))?;
                push("message", json!({"message":result["message"]}));
                push("status", json!({"status":Status::Completed.as_str()}));
                Outcome::Completed(push("final", result))
            }
            Err(error) => {
                if let Some(data) = self.active_tool.borrow().as_ref() {
                    push("toolResultUnknown", data.clone());
                }
                push("error", json!({"error":error,"fatal":true}));
                push("status", json!({"status":failure.as_str()}));
                Outcome::Failed(failure, error)
            }
        };
        Some(Finish { events, outcome })
    }

    pub(super) fn publish_finish(&self, finish: Finish) -> bool {
        if self.outcome().is_some() {
            return false;
        }
        let previous = self.len();
        self.events.borrow_mut().extend(finish.events);
        match &finish.outcome {
            Outcome::Completed(event) => {
                if let Err(error) = self.save_final() {
                    self.events.borrow_mut().truncate(previous);
                    return self.fail(Status::Failed, error);
                }
                self.prompt
                    .borrow_mut()
                    .complete(event.data["message"]["content"].as_str().unwrap());
            }
            Outcome::Failed(_, error) => {
                self.interrupt_tool();
                self.prompt.take();
                if let Some(mut after) = self.step_after.take() {
                    after.outcome(Err(&error.code));
                }
            }
            Outcome::Canceled => {
                self.prompt.take();
                self.interrupt_tool();
                self.step_after.take();
            }
        }
        self.stop_execution();
        let accepted = self.outcome.set(finish.outcome).is_ok();
        if !matches!(self.outcome(), Some(Outcome::Completed(_))) {
            self.close_checkpoint();
        }
        if matches!(self.outcome(), Some(Outcome::Canceled)) {
            let event = self.at(self.len() - 1).expect("cancellation status");
            self.notify_transition(self.phase.get(), &event);
        }
        self.notify_terminal();
        accepted
    }

    fn fail_at(&self, status: Status, error: AgentError, at: u64) -> bool {
        self.prepare_finish(Err(error), status, at)
            .is_some_and(|finish| self.publish_finish(finish))
    }

    pub fn finish(&self, phase: usize, reply: Result<Value, AgentError>) -> bool {
        self.check_phase(phase).is_ok()
            && self
                .prepare_finish(reply, Status::Failed, now())
                .is_some_and(|finish| self.publish_finish(finish))
    }

    pub(super) fn complete(&self, reply: Value) -> bool {
        self.prepare_finish(Ok(reply), Status::Failed, now())
            .is_some_and(|finish| self.publish_finish(finish))
    }

    pub fn finished_at(&self) -> Option<u64> {
        self.outcome()?;
        Some(self.events.borrow().last()?.meta.timestamp)
    }

    pub fn executor_id(&self) -> &str {
        self.executor.get().unwrap_or(&self.task.owner_id)
    }

    pub fn limits(&self) -> crate::limits::Limits {
        self.delegation
            .get()
            .map_or(self.task.limits, |(limits, _)| *limits)
    }

    pub(super) fn execution_caller(&self) -> Option<&crate::access::Access> {
        self.delegation
            .get()
            .map(|(_, access)| access)
            .or_else(|| self.caller.get())
    }

    pub fn parked(&self) -> bool {
        self.status() == Status::Working && self.execution.borrow().is_none()
    }

    pub(super) fn has_delegates(&self) -> bool {
        let mut delegates = self.delegates.borrow_mut();
        delegates.retain(|t| t.outcome().is_none());
        !delegates.is_empty()
    }

    pub fn status(&self) -> Status {
        match self.outcome() {
            None => self.phase.get(),
            Some(Outcome::Completed(_)) => Status::Completed,
            Some(Outcome::Failed(status, _)) => *status,
            Some(Outcome::Canceled) => Status::Canceled,
        }
    }

    #[cfg(feature = "test-utils")]
    pub fn mark_remote_live(&self) {
        self.remote_live.set(true);
    }

    pub fn cancel_decision(&self, status: &'static str) {
        self.cancel_status.set(Some(status));
        if let Err(error) = self.save_cancel_decision(status) {
            tracing::error!(task_id = self.task.id, code = %error.code, "Cannot save A2A cancellation status");
        }
        self.changed.send_replace(());
    }

    pub async fn wait_cancel(&self) {
        let mut changed = self.changed.subscribe();
        while self.cancel_status.get() == Some("pending") {
            changed.changed().await.expect("task holds sender");
        }
    }

    pub(super) fn changes(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    pub(super) fn submitting(&self) -> bool {
        self.submission.get() != 0 && self.executor.get().is_none()
    }

    pub(super) fn release_submission(&self) {
        self.submission.set(0);
        self.changed.send_replace(());
    }

    pub(super) async fn wait_drained(&self, executor: &str) {
        let mut changed = self.changes();
        while self.outcome().is_none()
            && (self.submitting() || self.executor.get().is_some_and(|id| id == executor))
        {
            changed.changed().await.expect("task holds sender");
        }
    }

    pub async fn wait_terminal(&self) {
        self.wait_until(None).await;
    }

    pub(super) async fn wait_until(&self, interrupt: Option<Status>) {
        let mut changed = self.changed.subscribe();
        while self.outcome().is_none() && Some(self.status()) != interrupt {
            changed.changed().await.expect("task holds sender");
        }
    }

    pub async fn wait(&self) -> Status {
        let start = self.len();
        let mut changed = self.changed.subscribe();
        while self.outcome().is_none() && !self.status().waiting() {
            if let Some((index, status)) = self.last_wait.get()
                && index > start
            {
                return status;
            }
            changed.changed().await.expect("task holds sender");
        }
        self.status()
    }

    pub fn len(&self) -> usize {
        self.events.borrow().len()
    }

    pub fn position(&self, id: &str) -> Option<usize> {
        let (_, n) = id.rsplit_once('-')?;
        let i = n.parse::<usize>().ok()?.checked_sub(1)?;
        self.events
            .borrow()
            .get(i)
            .filter(|e| e.meta.id == id)
            .map(|_| i)
    }

    pub fn at(&self, index: usize) -> Option<Arc<Event>> {
        self.events.borrow().get(index).cloned()
    }

    pub fn snapshot(&self) -> Vec<Arc<Event>> {
        self.events.borrow().clone()
    }

    pub fn subscribe(&self, after: Option<&str>, replay: bool) -> Option<Subscription> {
        let position = match after {
            Some(id) => self.position(id)? + 1,
            None if replay => 0,
            None => self.len(),
        };
        let mut live = self.fragments.borrow_mut();
        let fragments = live.upgrade().unwrap_or_else(|| {
            let buffer = Arc::new(Fragments::default());
            *live = Arc::downgrade(&buffer);
            buffer
        });
        Some(Subscription::Live(LiveSubscription {
            position,
            seen: self.published.get(),
            fragments,
        }))
    }

    pub(super) async fn delta(&self, request_id: &str, text: String) {
        let Some(buffer) = self.fragments.borrow().upgrade() else {
            return;
        };
        let seq = self.published.get() + 1;
        self.published.set(seq);
        let mut meta = self.meta("delta", now());
        meta.id = format!("d{}-{seq}", self.task.id);
        let event = Arc::new(Event {
            meta,
            data: json!({"requestId":request_id,"text":text}),
            attachments: Vec::new(),
        });
        {
            let mut queue = buffer.lock().unwrap();
            if queue.len() == LIVE_CAPACITY {
                queue.pop_front();
            }
            queue.push_back((self.len(), event));
        }
        self.changed.send_replace(());
        // A single HTTP chunk can contain more SSE frames than the buffer holds.
        if seq % 16 == 0 {
            tokio::task::yield_now().await;
            // A worker needs a round trip for each next(). Give the fastest reader
            // a bounded slice before eviction, even when the whole SSE batch is ready.
            if let Some(seen) = self.worker_seen.get() {
                let mut progress = seen.subscribe();
                let seen = *progress.borrow();
                // Once reading starts, keep two batches in reserve. With one spare
                // batch a lag of 47 skips the pause and jumps straight to 63.
                let reserve = if seen == 0 { 16 } else { 32 };
                if (LIVE_CAPACITY as u64 - reserve..=LIVE_CAPACITY as u64).contains(&(seq - seen)) {
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_millis(35),
                        progress.wait_for(|n| seq - *n <= 16),
                    )
                    .await;
                }
            }
        }
    }

    pub(super) async fn next_worker_event(
        &self,
        caller: &crate::access::Access,
        cursor: Subscription,
    ) -> Result<Option<(Subscription, Arc<Event>)>, AgentError> {
        let next = self.next_event(caller, cursor).await?;
        if let Some((Subscription::Live(cursor), _)) = &next {
            let progress = self
                .worker_seen
                .get_or_init(|| watch::channel(cursor.seen).0);
            progress.send_if_modified(|n| {
                let advanced = cursor.seen > *n;
                *n = (*n).max(cursor.seen);
                advanced
            });
        }
        Ok(next)
    }

    pub async fn next_event(
        &self,
        caller: &crate::access::Access,
        cursor: Subscription,
    ) -> Result<Option<(Subscription, Arc<Event>)>, AgentError> {
        let Subscription::Live(mut cursor) = cursor else {
            return Err(crate::registry::errors::denied());
        };
        // A cursor belongs to the task whose live buffer it keeps alive.
        if !self
            .fragments
            .borrow()
            .ptr_eq(&Arc::downgrade(&cursor.fragments))
            || !self.can_access(caller, "view")
        {
            return Err(crate::registry::errors::denied());
        }
        let event = tokio::select! {
            biased;
            _ = self.view_revoked(caller) => return Err(crate::registry::errors::denied()),
            event = self.read(&mut cursor) => event?,
        };
        Ok(event.map(|event| (Subscription::Live(cursor), event)))
    }

    async fn read(&self, cursor: &mut LiveSubscription) -> Result<Option<Arc<Event>>, AgentError> {
        let mut changed = self.changed.subscribe();
        loop {
            let unread = self.published.get() - cursor.seen;
            if unread > 0 {
                let buffer = cursor.fragments.lock().unwrap();
                if unread > buffer.len() as u64 {
                    return Err(AgentError::new(
                        crate::registry::errors::Kind::Agent,
                        "EVENT_STREAM_OVERFLOW",
                        "agent",
                        "Subscriber fell behind live generation",
                    ));
                }
                let (at, event) = &buffer[buffer.len() - unread as usize];
                if *at == cursor.position {
                    cursor.seen += 1;
                    return Ok(Some(event.clone()));
                }
            }
            if let Some(event) = self.at(cursor.position) {
                cursor.position += 1;
                return Ok(Some(event));
            }
            if self.finished_at().is_some() || self.status().waiting() {
                return Ok(None);
            }
            changed.changed().await.expect("task holds sender");
        }
    }
}

pub enum Command {
    Submit,
    Delegate(
        String,
        crate::limits::Limits,
        crate::access::Access,
        crate::access::Access,
        Option<Rc<super::recovery::Fork>>,
    ),
    Start(ExecutionContext),
    Pause,
    Resume,
    RequireInput(usize, Value),
    RequireApproval(usize, Value, u32, crate::tools::Interception),
    Decide(Rc<Approval>, Option<String>),
    Send(inference::llm::Message, Option<String>),
    Reject(&'static str),
    Expire(usize),
}

pub(super) struct Transition {
    pub target: Status,
    pub events: Vec<Arc<Event>>,
    status_index: usize,
    effect: Effect,
    deadline: Option<tokio::time::Instant>,
}

impl Transition {
    pub(super) fn volatile_response(&self) -> bool {
        matches!(&self.effect, Effect::Approval(_, hooks) if hooks.has_response())
    }
}

enum Effect {
    None,
    Answer(inference::llm::Message, Option<String>),
    Question(Option<String>),
    Approval(Option<Value>, crate::tools::Interception),
    Decision(Rc<Approval>, &'static str),
}

pub(super) fn unknown_tool_result() -> AgentError {
    AgentError::new(
        crate::registry::errors::Kind::Agent,
        "UNKNOWN_TOOL_RESULT",
        "agent",
        "Tool outcome unknown",
    )
}

pub fn invalid_state() -> AgentError {
    AgentError::new(
        crate::registry::errors::Kind::Agent,
        "TASK_INVALID_STATE",
        "agent",
        "Command not allowed in current task state",
    )
}

impl Store {
    pub(super) fn attach_delegate(
        &self,
        task: &Rc<RegisteredTask>,
        limits: crate::limits::Limits,
        access: crate::access::Access,
    ) -> Result<(), AgentError> {
        let chain = self.lineage(task);
        if chain.iter().any(|ancestor| {
            (ancestor.finishing.get() && !task.finishing.get()) || ancestor.outcome().is_some()
        }) {
            return Err(invalid_state());
        }
        task.delegation
            .set((limits, access))
            .map_err(|_| invalid_state())?;
        for ancestor in chain.into_iter().rev().skip(1) {
            ancestor.delegates.borrow_mut().push(task.clone());
        }
        Ok(())
    }

    pub(super) fn check_admission(
        &self,
        task: &Rc<RegisteredTask>,
        executor: &str,
        limits: crate::limits::Limits,
    ) -> Result<bool, AgentError> {
        if task.status() != Status::Created
            || task.submitting()
            || task.finishing.get()
            || task.changing.get()
        {
            return Err(invalid_state());
        }
        if let Some(code) = self.rejection(task, executor, limits.max_queue_size) {
            self.transition(task, Command::Reject(code))?;
            return Ok(false);
        }
        if task.len() + 1 + crate::limits::TERMINAL_EVENTS > limits.max_events as usize {
            return Err(self.fail_limit(task, "STORAGE_LIMIT"));
        }
        if executor != task.task.owner_id
            && self
                .lineage(task)
                .iter()
                .any(|t| t.finishing.get() || t.outcome().is_some())
        {
            return Err(invalid_state());
        }
        Ok(true)
    }

    pub fn transition(
        &self,
        task: &Rc<RegisteredTask>,
        command: Command,
    ) -> Result<(), AgentError> {
        self.transition_at(task, command, None)
    }

    pub(super) fn transition_at(
        &self,
        task: &Rc<RegisteredTask>,
        command: Command,
        reserved_at: Option<u64>,
    ) -> Result<(), AgentError> {
        if let Some(plan) = self.prepare_transition(task, command, reserved_at)? {
            self.publish_transition(task, plan)?;
        }
        Ok(())
    }

    pub(super) fn prepare_transition(
        &self,
        task: &Rc<RegisteredTask>,
        command: Command,
        reserved_at: Option<u64>,
    ) -> Result<Option<Transition>, AgentError> {
        use Command::*;
        use Status::*;
        let current = task.status();
        if task.changing.get()
            || (task.finishing.get() && reserved_at.is_none())
            || task.outcome().is_some()
        {
            return Err(invalid_state());
        }
        if matches!(command, Send(..)) && task.cancel_status.get() == Some("pending") {
            return Err(invalid_state());
        }
        if let Expire(phase) | RequireInput(phase, _) | RequireApproval(phase, ..) = &command
            && task.phase_id.get() != *phase
        {
            return Err(invalid_state());
        }
        let target = match (current, &command) {
            (Paused, Resume) if task.deferred_reply.borrow().is_some() => Working,
            (Created, Submit | Delegate(..)) | (Paused, Resume) | (InputRequired, Send(..)) => {
                Submitted
            }
            (Submitted, Start(_)) => Working,
            (Working, Start(_)) if task.parked() => Working,
            (Submitted | Working, Pause) => Paused,
            (Working, RequireInput(..)) => InputRequired,
            (Working, RequireApproval(..)) => ApprovalRequired,
            (ApprovalRequired, Decide(..) | Expire(_)) => Submitted,
            (Created | Submitted, Reject(code)) => {
                self.reject(task.clone(), super::lifecycle::error(code));
                return Ok(None);
            }
            (_, Expire(_)) => {
                task.fail(Expired, super::lifecycle::error("TASK_EXPIRED"));
                self.cancel_children(task.clone());
                return Ok(None);
            }
            _ => return Err(invalid_state()),
        };
        let (executor, limits) = match &command {
            Delegate(id, limits, ..) => (id.as_str(), task.limits().for_executor(*limits)),
            _ => (task.executor_id(), task.limits()),
        };
        if current == Created
            && reserved_at.is_none()
            && !self.check_admission(task, executor, limits)?
        {
            return Ok(None);
        }
        if matches!(command, Start(_))
            && reserved_at.is_none()
            && !self
                .next_ready(executor)
                .is_some_and(|next| Rc::ptr_eq(&next, task))
        {
            return Err(invalid_state());
        }
        if let Start(scope) = &command
            && current == Working
        {
            // Reacquiring a slot after joining descendants is not a new task phase.
            task.execution.replace(Some(scope.clone()));
            return Ok(None);
        }
        if let Decide(approval, _) = &command {
            if !task
                .approvals
                .borrow()
                .last()
                .is_some_and(|last| Rc::ptr_eq(last, approval))
                || approval.status.get() != "pending"
            {
                return Err(invalid_state());
            }
        }
        if matches!(command, Decide(..) | Send(..)) && self.input_expired(task) {
            return Err(invalid_state());
        }
        let open = if let Send(_, expected) = &command {
            let question = task
                .last_wait
                .get()
                .and_then(|(end, _)| task.at(end - 1))
                .filter(|e| e.data.get("callId").is_some());
            if let Some(id) = expected
                && question.as_ref().and_then(|e| e.data["callId"].as_str()) != Some(id.as_str())
            {
                return Err(invalid_state());
            }
            question
        } else {
            None
        };
        let extra = usize::from(matches!(
            command,
            Send(..) | RequireInput(..) | RequireApproval(..) | Decide(..) | Expire(_)
        )) + usize::from(
            open.as_ref()
                .is_some_and(|e| e.data.get("toolCallId").is_some()),
        );
        if current != Created
            && task.len() + 1 + extra + crate::limits::TERMINAL_EVENTS > limits.max_events as usize
        {
            return Err(self.fail_limit(task, "STORAGE_LIMIT"));
        }
        let at = reserved_at.unwrap_or_else(now);
        let mut question = None;
        let mut private = None;
        let mut effect = Effect::None;
        let mut deadline = None;
        let mut events = Vec::with_capacity(1 + extra);
        let append = |events: &mut Vec<Arc<Event>>, kind: &str, data: Value| {
            events.push(Arc::new(Event {
                meta: task.meta_at(kind, at, task.len() + events.len() + 1),
                data,
                attachments: Vec::new(),
            }));
        };
        match command {
            Submit | Delegate(..) => {
                if let Delegate(_, _, access, caller, fork) = &command {
                    self.attach_delegate(task, limits, access.clone())?;
                    if let Some(fork) = fork {
                        let _ = task.fork.set(fork.clone());
                    }
                    let _ = task.caller.set(caller.clone());
                }
                task.executor
                    .set(executor.into())
                    .map_err(|_| invalid_state())?;
            }
            Start(scope) => {
                if task.started_at.get().is_none() {
                    task.prompt.borrow_mut().start(self, task);
                    task.started_at.set(Some(at));
                }
                task.execution.replace(Some(scope));
            }
            Send(message, _) => {
                let answer = task.prompt.borrow().answer_text(&message)?;
                events.push(Arc::new(Event::input(&message, task.meta("message", at))));
                if let (Some(event), Some(answer)) = (open, &answer) {
                    let data = &event.data;
                    append(
                        &mut events,
                        "toolResult",
                        json!({
                            "name":crate::tools::REQUEST_INPUT, "requestId":data["requestId"],
                            "callId":data["callId"],"toolCallId":data["toolCallId"],"attempt":1,"result":answer
                        }),
                    );
                }
                effect = Effect::Answer(message, answer);
            }
            RequireApproval(_, mut data, ms, hooks) => {
                if data["sensitive"] == true {
                    let fields = data.as_object_mut().ok_or_else(invalid_state)?;
                    private = Some(
                        json!({"arguments":fields.remove("arguments"),"reason":fields.remove("reason")}),
                    );
                }
                data["approvalId"] = json!(format!(
                    "approval-{}",
                    data["callId"].as_str().ok_or_else(invalid_state)?
                ));
                question = Some((data, ms));
                effect = Effect::Approval(private, hooks);
            }
            Decide(..) | Expire(_) => {
                let approvals = task.approvals.borrow();
                let item = approvals.last().ok_or_else(invalid_state)?;
                let data = &item.event.data;
                let mut result = json!({"approvalId":data["approvalId"],"callId":data["callId"]});
                let (kind, status) = match command {
                    Decide(_, Some(reason)) => {
                        if item.private.is_none() {
                            result["reason"] = reason.into();
                        }
                        ("approvalRejected", "rejected")
                    }
                    Decide(_, None) => ("approvalGranted", "approved"),
                    _ => ("approvalExpired", "expired"),
                };
                effect = Effect::Decision(item.clone(), status);
                append(&mut events, kind, result);
            }
            RequireInput(_, data) => {
                if !data.is_object() {
                    return Err(invalid_state());
                }
                effect = Effect::Question(task.prompt.borrow().check_question(&data)?);
                question = Some((data, limits.input_timeout_ms));
            }
            _ => {}
        }
        let status_index = events.len();
        append(&mut events, "status", json!({"status":target.as_str()}));
        if let Some((mut data, ms)) = question {
            let ms = u64::from(ms);
            deadline = Some(tokio::time::Instant::now() + std::time::Duration::from_millis(ms));
            data["expiresAt"] = (at + ms).into();
            append(&mut events, target.as_str(), data);
        }
        Ok(Some(Transition {
            target,
            events,
            status_index,
            effect,
            deadline,
        }))
    }

    pub(super) fn publish_transition(
        &self,
        task: &Rc<RegisteredTask>,
        plan: Transition,
    ) -> Result<(), AgentError> {
        use Status::*;
        if task.outcome().is_some() {
            return Err(invalid_state());
        }
        let current = task.status();
        let Transition {
            target,
            events,
            status_index,
            effect,
            deadline,
        } = plan;
        let status_event = events[status_index].clone();
        match effect {
            Effect::None => {}
            Effect::Answer(message, answer) => {
                if let Some(text) = &answer
                    && let Some(after) = task.input_after.borrow_mut().as_mut()
                {
                    after.outcome(Ok((&Value::String(text.clone()), "success")));
                }
                task.prompt.borrow_mut().answer(message, answer);
                self.close_input_job(task);
            }
            Effect::Question(id) => task.prompt.borrow_mut().set_question(id),
            Effect::Approval(private, hooks) => {
                let item = Rc::new(Approval {
                    event: events[status_index + 1].clone(),
                    private: private.map(Arc::new),
                    status: Cell::new("pending"),
                    consumed: Cell::new(false),
                });
                task.approvals.borrow_mut().push(item.clone());
                task.prompt.borrow_mut().approval = Some((item, hooks));
            }
            Effect::Decision(item, status) => item.status.set(status),
        }
        if target.waiting() {
            task.stop_execution();
        }
        task.wait_deadline.set(deadline);
        task.phase.set(target);
        task.phase_id.set(task.len() + status_index + 1);
        task.events.borrow_mut().extend(events);
        if target.waiting() {
            task.last_wait.set(Some((task.len(), target)));
        }
        if target == Submitted {
            // The durable queue position is assigned on first admission.
            self.enqueue(task);
        } else if current == Paused && target == Working {
            self.wake.notify_one();
        }
        if target.waiting() || target == Submitted || (current == Paused && target == Working) {
            self.save_phase(task)?;
        }
        task.notify_transition(current, &status_event);
        task.changed.send_replace(());
        if target == InputRequired && task.task.parent_id.is_none() {
            self.open_input_job(task);
        } else if target == InputRequired
            && task.delegation.get().is_some()
            && task.task.parent_id.is_some()
        {
            let root = &self.lineage(task)[0];
            if root.outcome().is_none() {
                root.forwarded.borrow_mut().push_back(task.clone());
                self.forward_input(root, false)?;
            }
        } else if target == Submitted && current.waiting() {
            self.forward_input(task, false)?;
        }
        Ok(())
    }

    fn save_phase(&self, task: &Rc<RegisteredTask>) -> Result<(), AgentError> {
        self.save_transition(task, task.status())
            .inspect_err(|error| {
                task.fail(Status::Failed, error.clone());
                self.cancel_children(task.clone());
            })
    }

    pub fn checkpoint(&self, task: &Rc<RegisteredTask>) -> Result<(), AgentError> {
        if task.pause_requested.get() {
            self.transition(task, Command::Pause)?;
        }
        Ok(())
    }
}
