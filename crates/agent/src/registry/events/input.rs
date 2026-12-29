use super::{Command, Outcome, RegisteredTask, Status, Store, invalid_state, now};
use crate::registry::errors::AgentError;
use crate::registry::{
    Registry,
    store::{Record, Scope},
};
use serde_json::{Value, json};
use std::{rc::Rc, sync::Arc};

impl Store {
    pub fn send_input(
        &self,
        task: &Rc<RegisteredTask>,
        message: inference::llm::Message,
        call_id: Option<String>,
    ) -> Result<(), AgentError> {
        let source = self.answer_target(task)?;
        self.transition(&source, Command::Send(message, call_id))?;
        if !Rc::ptr_eq(&source, task) {
            self.forward_input(task, false)?;
        }
        Ok(())
    }

    pub(in crate::registry) fn answer_target(
        &self,
        task: &Rc<RegisteredTask>,
    ) -> Result<Rc<RegisteredTask>, AgentError> {
        if task.status() != Status::InputRequired || task.changing.get() || task.finishing.get() {
            return Err(invalid_state());
        }
        if task.resume_after_input.get().is_some() {
            return Ok(task.input_source());
        }
        if task.task.parent_id.is_some()
            && task.delegation.get().is_some()
            && self.lineage(task)[0]
                .forwarded
                .borrow()
                .iter()
                .any(|t| Rc::ptr_eq(t, task))
        {
            return Err(invalid_state());
        }
        Ok(task.clone())
    }

    pub(in crate::registry) fn restore_forwarded_inputs(&self) -> crate::Result<()> {
        let mut roots = Vec::new();
        let mut waiting = Vec::new();
        for record in self.records.values() {
            let Record::Task(task) = record else { continue };
            if task.task.parent_id.is_none() {
                roots.push(task);
                if task.resume_after_input.get().is_some() && task.outcome().is_none() {
                    let event = task
                        .at(task.phase_id.get())
                        .ok_or(crate::Error::ForwardedQuestion)?;
                    let id = event.data["sourceTaskId"]
                        .as_str()
                        .ok_or(crate::Error::InputSource)?;
                    let Some(Record::Task(source)) = self.records.get(id) else {
                        return Err(crate::Error::SourceTask);
                    };
                    if !(source.task.parent_id.is_some()
                        && Rc::ptr_eq(&self.lineage(source)[0], task))
                    {
                        return Err(crate::Error::InvalidSourceTask);
                    };
                    if source.status() == Status::InputRequired {
                        let question = source
                            .at(source.phase_id.get())
                            .ok_or(crate::Error::SourceEvent)?;
                        if !(source.delegation.get().is_some()
                            && event.data["sourceAgentId"] == source.executor_id()
                            && event.data["callId"] == question.data["callId"]
                            && event.data["expiresAt"] == question.data["expiresAt"]
                            && event.data["question"] == question.data["question"]
                            && event.data.get("options") == question.data.get("options"))
                        {
                            return Err(crate::Error::QuestionMismatch);
                        };
                    }
                    // The source may have accepted the reply just before a crash.
                    task.forwarded.borrow_mut().push_back(source.clone());
                }
            } else if task.status() == Status::InputRequired && task.delegation.get().is_some() {
                let question = task
                    .at(task.phase_id.get())
                    .ok_or(crate::Error::ChildQuestion)?;
                waiting.push((question.meta.timestamp, task.submission.get(), task));
            }
        }
        waiting.sort_by_key(|(at, seq, _)| (*at, *seq));
        for (_, _, task) in waiting {
            let chain = self.lineage(task);
            let mut queue = chain[0].forwarded.borrow_mut();
            if !queue.front().is_some_and(|first| Rc::ptr_eq(first, task)) {
                queue.push_back(task.clone());
            }
        }
        for root in roots {
            self.forward_input(root, false)?;
        }
        Ok(())
    }

    pub(in crate::registry) fn forward_input(
        &self,
        root: &Rc<RegisteredTask>,
        checkpoint: bool,
    ) -> Result<bool, AgentError> {
        if root.forwarded.borrow().is_empty() {
            return Ok(false);
        }
        let Some(plan) = self.prepare_forward(root, checkpoint, None, |_| false)? else {
            return Ok(root.resume_after_input.get().is_some());
        };
        let waiting = plan.resume.is_some();
        if root.database_registration.get() {
            // A question can arrive while the root is running. Write it at its next safe point.
            root.changing.set(true);
            self.pending_forwards
                .borrow_mut()
                .push((root.clone(), checkpoint));
            self.stop_ready.notify_one();
        } else {
            self.publish_forward(root, plan)?;
        }
        Ok(waiting)
    }

    // The source owns the tool continuation and the timer. The root only relays the question.
    pub(in crate::registry) fn prepare_forward(
        &self,
        root: &Rc<RegisteredTask>,
        checkpoint: bool,
        incoming: Option<(&RegisteredTask, &crate::Event)>,
        closing: impl Fn(&RegisteredTask) -> bool,
    ) -> Result<Option<Forward>, AgentError> {
        use Status::*;
        if root.submitting()
            || root.changing.get()
            || root.starting.get()
            || root.finishing.get()
            || root.outcome().is_some()
        {
            return Ok(None);
        }
        let resumed = root.resume_after_input.get();
        let pending = root.forwarded.borrow();
        let waiting = |t: &RegisteredTask| t.status() == InputRequired && !closing(t);
        if resumed.is_some() && pending.front().is_some_and(|t| waiting(t)) {
            return Ok(None);
        }
        let mut events = Vec::with_capacity(3);
        let at = now();
        let mut append = |kind, data| {
            events.push(Arc::new(crate::Event {
                meta: root.meta_at(kind, at, root.len() + events.len() + 1),
                data,
                attachments: Vec::new(),
            }));
        };
        if let Some(resume) = resumed {
            append("status", json!({"status":resume.as_str()}));
        }
        let open = pending.iter().find(|t| waiting(t) && !t.finishing.get());
        let question;
        let next = if let Some(source) = open {
            let (end, _) = source.last_wait.get().ok_or_else(invalid_state)?;
            question = source.at(end - 1).ok_or_else(invalid_state)?;
            Some((source.as_ref(), question.as_ref()))
        } else {
            incoming
        };
        let Some((source, question)) = next else {
            return Ok(resumed.map(|target| Forward {
                target,
                events,
                resume: None,
            }));
        };
        let resume = match resumed.unwrap_or_else(|| root.status()) {
            Working if resumed.is_some() || root.parked() => Working,
            Working if checkpoint => Submitted,
            status @ (Created | Submitted | Paused) => status,
            _ => return Ok(None),
        };
        if root.len() + usize::from(resumed.is_some()) + 3 + crate::limits::TERMINAL_EVENTS
            > root.limits().max_events as usize
        {
            drop(pending);
            return Err(self.fail_limit(root, "STORAGE_LIMIT"));
        }
        let mut data = json!({
            "sourceTaskId":source.task.id, "sourceAgentId":source.executor_id(),
            "callId":question.data["callId"], "question":question.data["question"],
            "expiresAt":question.data["expiresAt"]
        });
        if let Some(options) = question.data.get("options") {
            data["options"] = options.clone();
        }
        append("status", json!({"status":InputRequired.as_str()}));
        append("inputRequired", data);
        Ok(Some(Forward {
            target: InputRequired,
            events,
            resume: Some(resume),
        }))
    }

    pub(in crate::registry) fn publish_forward(
        &self,
        root: &Rc<RegisteredTask>,
        plan: Forward,
    ) -> Result<(), AgentError> {
        if root.resume_after_input.get().is_some() {
            self.close_input_job(root);
        }
        root.forwarded
            .borrow_mut()
            .retain(|t| t.status() == Status::InputRequired);
        if plan.resume.is_some() {
            root.stop_execution();
        }
        root.resume_after_input.set(plan.resume);
        root.phase.set(plan.target);
        root.events.borrow_mut().extend(plan.events);
        root.phase_id
            .set(root.len() - usize::from(plan.resume.is_some()));
        if plan.resume.is_some() {
            root.last_wait.set(Some((root.len(), plan.target)));
        }
        self.save_phase(root)?;
        root.changed.send_replace(());
        if plan.resume.is_some() {
            self.open_input_job(root);
        } else {
            self.wake.notify_one();
        }
        Ok(())
    }
}

pub(in crate::registry) struct Forward {
    pub target: Status,
    pub events: Vec<Arc<crate::Event>>,
    pub(in crate::registry) resume: Option<Status>,
}

#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Decision {
    Answer {
        message: String,
    },
    Cancel {
        #[serde(rename = "reason")]
        _reason: Option<String>,
    },
}

impl RegisteredTask {
    pub(in crate::registry) fn input_source(self: &Rc<Self>) -> Rc<Self> {
        if self.resume_after_input.get().is_some() {
            self.forwarded.borrow()[0].clone()
        } else {
            self.clone()
        }
    }

    pub(in crate::registry) fn input_request(&self, phase: usize) -> String {
        let event = self.at(phase).expect("input event follows status");
        let mut data = json!({"question":event.data["question"]});
        if let Some(options) = event.data.get("options") {
            data["options"] = options.clone();
        }
        data.to_string()
    }

    fn input_result(&self) -> Option<&Value> {
        match self.outcome()? {
            Outcome::Completed(event) => Some(&event.data),
            _ => None,
        }
    }

    fn input_open(&self, phase: usize) -> bool {
        self.status() == Status::InputRequired && self.phase_id.get() == phase
    }
}

pub(in crate::registry) enum InputWrite {
    Start(Rc<RegisteredTask>, usize),
    Finish(Rc<RegisteredTask>, usize, Rc<RegisteredTask>),
    Apply(Rc<RegisteredTask>, usize, Option<Value>),
}

impl Store {
    fn queue_input_write(&self, action: InputWrite) {
        self.input_writes.borrow_mut().push(action);
        self.stop_ready.notify_one();
    }

    pub(super) fn open_input_job(&self, root: &Rc<RegisteredTask>) {
        let phase = root.phase_id.get();
        if root.database_registration.get() {
            self.queue_input_write(InputWrite::Start(root.clone(), phase));
        } else {
            self.pending_inputs
                .borrow_mut()
                .push(InputWrite::Start(root.clone(), phase));
            self.wake.notify_one();
        }
    }

    pub(super) fn close_input_job(&self, root: &RegisteredTask) {
        if let Some(handler) = root.input_job.take() {
            self.cancel(handler);
        }
    }

    pub(in crate::registry) fn input_expired(&self, source: &Rc<RegisteredTask>) -> bool {
        if source
            .wait_deadline
            .get()
            .is_some_and(|at| tokio::time::Instant::now() >= at)
        {
            if !source.database_registration.get() {
                let _ = self.transition(source, Command::Expire(source.phase_id.get()));
            }
            self.wake.notify_one();
            return true;
        }
        false
    }
}

impl Registry {
    pub(in crate::registry) async fn answer_input(
        &self,
        root: &Rc<RegisteredTask>,
        message: inference::llm::Message,
        call_id: Option<String>,
        incoming: Option<&str>,
    ) -> Result<(), AgentError> {
        let source = self.store.borrow().answer_target(root)?;
        self.change_phase_with_message(&source, Command::Send(message, call_id), incoming)
            .await?;
        if !Rc::ptr_eq(&source, root) {
            self.store.borrow().forward_input(root, false)?;
        }
        // An answer to the root's own question may expose a queued child question.
        if root.changing.get() {
            root.changes().changed().await.expect("task holds sender");
        }
        Ok(())
    }

    // Only the two writes survive shutdown. Waiting for the handler must remain interruptible.
    pub(in crate::registry) async fn write_input(&self, action: InputWrite) {
        match action {
            InputWrite::Start(root, phase) => {
                if let Some(handler) = self.start_input_job(&root, phase).await {
                    let store = self.store.borrow();
                    store
                        .pending_inputs
                        .borrow_mut()
                        .push(InputWrite::Finish(root, phase, handler));
                    store.wake.notify_one();
                }
            }
            InputWrite::Finish(root, phase, handler) => {
                self.finish_input_job(&root, phase, handler.input_result())
                    .await
            }
            InputWrite::Apply(root, phase, reply) => {
                self.finish_input_job(&root, phase, reply.as_ref()).await
            }
        }
    }

    pub(in crate::registry) async fn handle_input(&self, action: InputWrite) {
        match action {
            InputWrite::Apply(..) => self.store.borrow().queue_input_write(action),
            InputWrite::Start(ref root, _) if root.database_registration.get() => {
                self.store.borrow().queue_input_write(action);
            }
            InputWrite::Start(root, phase) => {
                if let Some(handler) = self.start_input_job(&root, phase).await {
                    handler.wait_terminal().await;
                    self.finish_input_job(&root, phase, handler.input_result())
                        .await;
                }
            }
            InputWrite::Finish(root, phase, handler) => {
                handler.wait_terminal().await;
                self.store
                    .borrow()
                    .queue_input_write(InputWrite::Finish(root, phase, handler));
            }
        }
    }

    async fn finish_input_job(
        &self,
        root: &Rc<RegisteredTask>,
        phase: usize,
        result: Option<&Value>,
    ) {
        if !root.input_open(phase) || root.changing.get() || root.finishing.get() {
            return;
        }
        let source = root.input_source();
        if source.changing.get()
            || source.finishing.get()
            || self.store.borrow().input_expired(&source)
        {
            return;
        }
        let decision = match result {
            Some(data) if data["finishReason"] == "stop" => data["message"]["content"]
                .as_str()
                .and_then(|s| serde_json::from_str::<Decision>(s).ok()),
            _ => None,
        };
        match decision {
            Some(Decision::Answer { message }) if !message.trim().is_empty() => {
                let call_id = root.at(phase).expect("input event follows status").data["callId"]
                    .as_str()
                    .map(str::to_owned);
                let reply = inference::llm::Message::Text {
                    role: "user".into(),
                    content: message,
                };
                if let Err(error) = self.answer_input(root, reply, call_id, None).await
                    && root.input_open(phase)
                    && !self.store.borrow().input_expired(&source)
                {
                    if error.source == "database" {
                        if source.fail(Status::Failed, error) {
                            self.store.borrow().cancel_children(source);
                        }
                    } else {
                        self.store
                            .borrow()
                            .cancel_with(source, Some("INPUT_HANDLER_FAILED"));
                    }
                }
            }
            Some(Decision::Cancel { .. }) => self
                .store
                .borrow()
                .cancel_with(source, Some("INPUT_HANDLER_CANCELED")),
            _ => self
                .store
                .borrow()
                .cancel_with(source, Some("INPUT_HANDLER_FAILED")),
        }
    }

    async fn start_input_job(
        &self,
        root: &Rc<RegisteredTask>,
        phase: usize,
    ) -> Option<Rc<RegisteredTask>> {
        if !root.input_open(phase) || root.finishing.get() {
            return None;
        }
        let owner = self.live(&root.task.owner_id).ok()?;
        let target = owner.input_handler.as_deref()?;
        let source = root.input_source();
        if self.store.borrow().input_expired(&source) {
            return None;
        }
        let caller = source.caller.get()?;
        let handler = if let Some(saved) = root.input_job.take() {
            saved
        } else {
            self.register_input_job(root, phase, &source, owner.concurrency)
                .await?
        };
        if !root.input_open(phase)
            || root.finishing.get()
            || source.finishing.get()
            || handler.finishing.get()
        {
            self.store.borrow().cancel(handler);
            return None;
        }
        root.input_job.set(Some(handler.clone()));
        let result = if root.database_registration.get() {
            self.submit_for_worker(&handler, Some(target), caller).await
        } else {
            self.delegate(&handler, &owner, target, caller)
        };
        if result.is_err() {
            let store = self.store.borrow();
            store.cancel(handler);
            if root.input_open(phase) && !root.changing.get() && !source.changing.get() {
                store.cancel_with(source, Some("INPUT_HANDLER_FAILED"));
            }
            return None;
        }
        Some(handler)
    }

    async fn register_input_job(
        &self,
        root: &Rc<RegisteredTask>,
        phase: usize,
        source: &Rc<RegisteredTask>,
        concurrency: crate::Concurrency,
    ) -> Option<Rc<RegisteredTask>> {
        let request = crate::Request {
            message: Arc::new(inference::llm::Message::Text {
                role: "user".into(),
                content: root.input_request(phase),
            }),
            metadata: json!({}),
            limits: Default::default(),
            priority: root.task.request.priority,
            detached: source.task.request.detached,
            require_approval: false,
            tools: None,
        };
        // Descendants inherit this restriction through prepare_task.
        let tools = root
            .task
            .tools
            .iter()
            .filter(|id| id.as_str() != crate::tools::REQUEST_INPUT)
            .cloned()
            .collect();
        let scope = Scope::Children(root.task.id.clone());
        let durable = root.database_registration.get();
        let job = self.store.borrow().prepare_task(
            &root.task.owner_id,
            &root.task.initiator,
            &scope,
            concurrency,
            root.limits(),
            Arc::new(request),
            tools,
            vec![],
            durable,
        );
        let Ok(handler) = job else {
            self.store
                .borrow()
                .cancel_with(source.clone(), Some("INPUT_HANDLER_FAILED"));
            return None;
        };
        handler.is_input_job.set(true);
        if let Some(authority) = root.authority.get() {
            let _ = handler.authority.set(authority.clone());
        }
        if durable {
            // Linking the next handler and closing its predecessor both update the root execution.
            let _usage = root.usage_write.get_or_init(Default::default).lock().await;
            if !root.input_open(phase) || root.finishing.get() || source.finishing.get() {
                return None;
            }
            let event = root.at(phase).expect("input event follows status");
            let db = self.system_database.as_ref().expect("registered task");
            if self
                .persist_registration(
                    db,
                    self.task_subject(root),
                    &handler,
                    &scope,
                    false,
                    Some(&event),
                    None,
                )
                .await
                .is_err()
            {
                if root.input_open(phase) && !root.changing.get() && !source.changing.get() {
                    self.store
                        .borrow()
                        .cancel_with(source.clone(), Some("INPUT_HANDLER_FAILED"));
                }
                return None;
            }
        }
        self.store
            .borrow_mut()
            .insert_registration(&scope, handler.clone());
        Some(handler)
    }
}
