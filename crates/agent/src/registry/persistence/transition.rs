use super::{Registry, TaskRevision, tasks::attachments, writes};
use crate::Status;
use crate::{
    registry::errors::AgentError,
    registry::events::{self, Outcome, RegisteredTask},
};
use database::{Database, Object, Value};
use serde_json::json;
use std::{rc::Rc, sync::Arc};

mod reconcile;
pub(in crate::registry) use reconcile::{FailedWrite, UnconfirmedCall};

type Row = (Object, serde_json::Value);
type Relay = (Rc<RegisteredTask>, events::Forward);

impl TaskRevision {
    pub(super) fn publish(self, task: &RegisteredTask, id: uuid::Uuid) {
        task.database_write.set(Some(id));
        task.database_revision.set(Some(self));
        task.prompt
            .borrow_mut()
            .internal
            .retain(|position, _| *position > self.seq);
    }

    pub(in crate::registry) fn current(task: &RegisteredTask) -> Result<Self, AgentError> {
        if let Some(head) = task.database_revision.get() {
            // At most one private companion can follow each public event.
            if head.internal > head.seq || head.seq > task.len() {
                return Err(events::invalid_state());
            }
            return Ok(head);
        }
        if task.executor.get().is_none() {
            return Ok(Self {
                revision: 1,
                status: Status::Created,
                seq: 2,
                internal: 0,
            });
        }
        // Older journals only persisted the first submission and the first start.
        let (revision, status) = if task.started_at.get().is_some() {
            (3, Status::Working)
        } else {
            (2, Status::Submitted)
        };
        (2..task.len())
            .find_map(|index| {
                let e = task.at(index)?;
                (e.meta.kind == "status" && e.data["status"] == status.as_str()).then_some(Self {
                    revision,
                    status,
                    seq: index + 1,
                    internal: 0,
                })
            })
            .ok_or_else(events::invalid_state)
    }
}

enum Operation {
    Tool(serde_json::Value),
    Remote(Option<Arc<crate::Event>>),
    CancelDecision(&'static str),
}

pub(in crate::registry) struct CallWrite {
    task: Rc<RegisteredTask>,
    operation: Operation,
    reply: tokio::sync::oneshot::Sender<Result<(), AgentError>>,
}

impl Registry {
    pub(in crate::registry) async fn persist_call(
        &self,
        task: &Rc<RegisteredTask>,
        call: serde_json::Value,
    ) -> Result<(), AgentError> {
        if !task.database_registration.get() {
            return Ok(());
        }
        self.queue_operation(task, Operation::Tool(call)).await
    }

    pub(in crate::registry) async fn save_remote(
        &self,
        task: &Rc<RegisteredTask>,
        event: Option<(&str, serde_json::Value)>,
    ) -> Result<(), AgentError> {
        if !task.database_registration.get() {
            if let Some((kind, data)) = event {
                self.store.borrow().record(task, kind, data)?;
            }
            return Ok(());
        }
        let event = if let Some((kind, data)) = event {
            self.store.borrow().check_event_space(task, 1)?;
            Some(Arc::new(crate::Event {
                meta: task.meta(kind, events::now()),
                data,
                attachments: vec![],
            }))
        } else {
            None
        };
        self.queue_operation(task, Operation::Remote(event)).await
    }

    pub(in crate::registry) async fn save_cancel(
        &self,
        task: &Rc<RegisteredTask>,
        decision: &'static str,
    ) -> Result<(), AgentError> {
        if task.database_registration.get() {
            self.queue_operation(task, Operation::CancelDecision(decision))
                .await?;
        }
        Ok(())
    }

    async fn queue_operation(
        &self,
        task: &Rc<RegisteredTask>,
        operation: Operation,
    ) -> Result<(), AgentError> {
        if task.outcome().is_some() || task.finishing.get() || task.changing.replace(true) {
            return Err(events::invalid_state());
        }
        // A tool deadline may drop the caller while the database is committing.
        let (reply, result) = tokio::sync::oneshot::channel();
        {
            let store = self.store.borrow();
            store.call_writes.borrow_mut().push(CallWrite {
                task: task.clone(),
                operation,
                reply,
            });
            store.stop_ready.notify_one();
        }
        result.await.map_err(|_| events::invalid_state())?
    }

    pub(in crate::registry) async fn write_call(&self, write: CallWrite) {
        let CallWrite {
            task,
            operation,
            reply,
        } = write;
        let db = self.system_database.as_ref().expect("registered task");
        let result = async {
            let chain = self.store.borrow().lineage(&task);
            let _usage = chain[0]
                .usage_write
                .get_or_init(Default::default)
                .lock()
                .await;
            let extra = match &operation {
                Operation::Tool(_) | Operation::CancelDecision(_) => &[][..],
                Operation::Remote(event) => event.as_slice(),
            };
            let (mut row, next) = self.transition_row(&chain, task.status(), extra, None)?;
            let id = uuid::Uuid::new_v4();
            if let Operation::Tool(call) = &operation {
                row.0.insert("call", call.clone());
            } else if let Operation::CancelDecision(decision) = &operation {
                row.0.insert("cancel_decision", (*decision).to_owned());
            }
            if let Err(error) = Self::write_transitions(db, vec![row], id).await {
                if let Operation::Tool(call) = operation {
                    task.unconfirmed_call.replace(Some(UnconfirmedCall {
                        id,
                        next,
                        call,
                        uncertain: error.code == "DATABASE_OUTCOME_UNKNOWN",
                    }));
                }
                return Err(error);
            }
            if let Operation::Remote(Some(event)) = operation {
                task.publish_events(vec![event]);
            }
            next.publish(&task, id);
            Ok(())
        }
        .await;
        task.changing.set(false);
        task.changed.send_replace(());
        let store = self.store.borrow();
        if task.finishing.get() {
            store.stop_ready.notify_one();
        }
        store.wake.notify_one();
        let _ = reply.send(result);
    }

    pub(in crate::registry) async fn change_phase(
        &self,
        task: &Rc<RegisteredTask>,
        command: events::Command,
    ) -> Result<(), AgentError> {
        self.change_phase_with_message(task, command, None).await
    }

    pub(in crate::registry) async fn change_phase_with_message(
        &self,
        task: &Rc<RegisteredTask>,
        command: events::Command,
        incoming: Option<&str>,
    ) -> Result<(), AgentError> {
        let Some(db) = self
            .system_database
            .as_ref()
            .filter(|_| task.database_registration.get())
        else {
            return self.store.borrow().transition(task, command);
        };
        let Some(plan) = self
            .store
            .borrow()
            .prepare_transition(task, command, None)?
        else {
            return Ok(());
        };
        task.changing.set(true);
        let written = self
            .persist_events(
                db,
                task,
                plan.target,
                &plan.events,
                None,
                plan.volatile_response(),
                incoming,
            )
            .await;
        task.changing.set(false);
        task.changed.send_replace(());
        let store = self.store.borrow();
        if task.finishing.get() {
            store.stop_ready.notify_one();
        }
        store.wake.notify_one();
        let relay = written?;
        let result = store.publish_transition(task, plan);
        let forwarded = self.publish_relay(relay);
        result.and(forwarded)
    }

    fn publish_relay(&self, relay: Option<Relay>) -> Result<(), AgentError> {
        if let Some((root, plan)) = relay {
            root.changing.set(false);
            self.store.borrow().publish_forward(&root, plan)?;
        }
        Ok(())
    }

    pub(in crate::registry) async fn persist_forward(
        &self,
        root: Rc<RegisteredTask>,
        checkpoint: bool,
    ) {
        let db = self.system_database.as_ref().expect("registered task");
        let _usage = root.usage_write.get_or_init(Default::default).lock().await;
        // A cancellation or expiry can win the tree lock before this deferred write.
        root.changing.set(false);
        let plan = self
            .store
            .borrow()
            .prepare_forward(&root, checkpoint, None, |_| false);
        let result = match plan {
            Ok(Some(plan)) => self
                .write_branch(db, &root, vec![], Some(plan), uuid::Uuid::new_v4())
                .await
                .and_then(|relay| self.publish_relay(relay)),
            Ok(None) => {
                if checkpoint && root.status() == Status::Working {
                    root.execution.take();
                }
                root.changed.send_replace(());
                self.store.borrow().wake.notify_one();
                Ok(())
            }
            Err(error) => Err(error),
        };
        let store = self.store.borrow();
        store.stop_ready.notify_one();
        if let Err(error) = result
            && root.fail(Status::Failed, error)
        {
            store.cancel_children(root.clone());
        }
    }

    pub(in crate::registry) async fn persist_start(
        &self,
        task: &Rc<RegisteredTask>,
    ) -> Result<u64, AgentError> {
        let agent = self.live(task.executor_id())?;
        self.check_run(task, &agent)?;
        if task.status() != Status::Submitted {
            return Err(events::invalid_state());
        }
        // A submission restored from the database has no journal for the next in-flight turn yet.
        if task.checkpoint.borrow().is_none() {
            self.store
                .borrow()
                .save_transition(task, Status::Submitted)?;
        }
        let at = events::now();
        let working = Arc::new(crate::Event {
            meta: task.meta("status", at),
            data: json!({"status":"working"}),
            attachments: Vec::new(),
        });
        let db = self.system_database.as_ref().expect("durable task start");
        self.persist_events(db, task, Status::Working, &[working], None, false, None)
            .await?;
        Ok(at)
    }

    pub(in crate::registry) async fn expire_wait(&self, task: &Rc<RegisteredTask>, phase: usize) {
        if task.phase_id.get() != phase
            || task.changing.get()
            || task.finishing.get()
            || task.outcome().is_some()
        {
            return;
        }
        let command = events::Command::Expire(phase);
        if task.status() == Status::InputRequired
            && task.database_registration.get()
            && let Some(db) = &self.system_database
        {
            let error = AgentError::new(
                crate::registry::errors::Kind::Agent,
                "TASK_EXPIRED",
                "agent",
                "TASK_EXPIRED",
            );
            if let Some(finish) = task.prepare_finish(Err(error), Status::Expired, events::now()) {
                self.persist_terminal(db, task, finish).await;
            }
        } else if let Err(error) = self.change_phase(task, command).await
            && task.fail(Status::Failed, error)
        {
            self.store.borrow().cancel_children(task.clone());
        }
    }

    pub(in crate::registry) async fn park(
        &self,
        task: &Rc<RegisteredTask>,
    ) -> Result<(), AgentError> {
        if let Some(db) = self
            .system_database
            .as_ref()
            .filter(|_| task.database_registration.get())
        {
            task.changing.set(true);
            let result = self
                .persist_events(db, task, Status::Working, &[], None, false, None)
                .await;
            task.changing.set(false);
            if task.finishing.get() {
                self.store.borrow().stop_ready.notify_one();
                return Ok(());
            }
            result?;
        }
        let store = self.store.borrow();
        store.save_transition(task, Status::Working)?;
        task.execution.take();
        store.forward_input(task, false)?;
        store.wake.notify_one();
        Ok(())
    }

    pub(in crate::registry) async fn finish_turn(
        &self,
        task: &Rc<RegisteredTask>,
        phase: usize,
        reply: Result<serde_json::Value, AgentError>,
    ) {
        let failed = reply.is_err();
        let Some(db) = self
            .system_database
            .as_ref()
            .filter(|_| task.database_registration.get())
        else {
            if task.finish(phase, reply) && failed {
                self.store.borrow().cancel_children(task.clone());
            }
            return;
        };
        if task.check_phase(phase).is_err() {
            return;
        }
        let Some(finish) = task.prepare_finish(reply, Status::Failed, events::now()) else {
            return;
        };
        self.persist_terminal(db, task, finish).await;
    }

    pub(in crate::registry) async fn persist_terminal(
        &self,
        db: &Database,
        task: &Rc<RegisteredTask>,
        finish: events::Finish,
    ) {
        // Reserve the tail of the event log until the transaction has a verdict.
        task.finishing.set(true);
        let target = match &finish.outcome {
            Outcome::Failed(status, _) => *status,
            Outcome::Completed(_) => Status::Completed,
            Outcome::Canceled => unreachable!(),
        };
        let written = self
            .persist_events(
                db,
                task,
                target,
                &finish.events,
                Some(&finish.outcome),
                false,
                None,
            )
            .await;
        task.finishing.set(false);
        match written {
            Ok(relay) => {
                task.publish_finish(finish);
                let _ = self.publish_relay(relay);
            }
            Err(error) => {
                task.fail(Status::Failed, error);
            }
        }
        if task.status() != Status::Completed {
            self.store.borrow().cancel_children(task.clone());
        }
    }

    pub(in crate::registry) async fn persist_stops(&self, stops: crate::registry::store::Stops) {
        use crate::registry::store::Stop;
        let root = self.store.borrow().lineage(&stops[0].0)[0].clone();
        let _usage = root.usage_write.get_or_init(Default::default).lock().await;
        let id = uuid::Uuid::new_v4();
        let mut plans = Vec::with_capacity(stops.len());
        let mut rows = Vec::with_capacity(stops.len());
        let result = async {
            for (task, stop) in &stops {
                let (status, finish) = match stop {
                    Stop::Cancel(code) => (Status::Canceled, task.prepare_cancel(*code)),
                    Stop::Fail(status, error) => {
                        let finish = task
                            .plan_finish(Err(error.clone()), *status, events::now())
                            .ok_or_else(events::invalid_state)?;
                        (*status, finish)
                    }
                };
                let chain = self.store.borrow().lineage(task);
                let (row, next) =
                    self.transition_row(&chain, status, &finish.events, Some(&finish.outcome))?;
                rows.push(row);
                plans.push((finish, next));
            }
            let plan =
                if root.database_registration.get() && root.resume_after_input.get().is_some() {
                    self.store
                        .borrow()
                        .prepare_forward(&root, false, None, |source| {
                            stops.iter().any(|(task, _)| task.task.id == source.task.id)
                        })?
                } else {
                    None
                };
            self.write_branch(
                self.system_database.as_ref().expect("registered task"),
                &root,
                rows,
                plan,
                id,
            )
            .await
        }
        .await;
        // Publish the entire branch without yielding between its tasks.
        let mut plans = plans.into_iter();
        for (task, _) in &stops {
            task.finishing.set(false);
            match &result {
                Ok(_) => {
                    let (finish, next) = plans.next().expect("committed task");
                    next.publish(task, id);
                    task.publish_finish(finish);
                }
                Err(error) => {
                    task.fail(Status::Failed, error.clone());
                }
            }
            if let Some(mut after) = task.take_run_observers() {
                after.enqueue_remaining();
            }
        }
        if let Ok(relay) = result {
            let _ = self.publish_relay(relay);
        }
        self.store.borrow().after_stop(&stops[0].0);
    }

    async fn persist_events(
        &self,
        db: &Database,
        task: &Rc<RegisteredTask>,
        target: Status,
        events: &[Arc<crate::Event>],
        outcome: Option<&Outcome>,
        volatile_response: bool,
        incoming: Option<&str>,
    ) -> Result<Option<Relay>, AgentError> {
        let chain = self.store.borrow().lineage(task);
        // Snapshot counters only after earlier writes for this tree have finished.
        let _usage = chain[0]
            .usage_write
            .get_or_init(Default::default)
            .lock()
            .await;
        // Parallel model calls can finish together. Serialize allocation of the dialogue counter.
        let completion = (target == Status::Completed).then(|| {
            let subject = self.task_subject(task);
            self.store
                .borrow_mut()
                .database_contexts
                .entry(task.task.context_id.clone())
                .or_insert_with(|| super::ContextBinding::new(subject, false))
                .completion
                .clone()
        });
        let _counter = match &completion {
            Some(lock) => Some(lock.lock().await),
            None => None,
        };
        let (mut row, next) = self.transition_row(&chain, target, events, outcome)?;
        if let Some(mid) = incoming {
            let answer = events
                .iter()
                .find(|e| e.meta.kind == "message" && e.data["message"]["role"] == "user")
                .ok_or_else(events::invalid_state)?;
            row.0.insert("mid", mid.to_owned());
            row.0.insert("root", chain[0].task.id.clone());
            row.0.insert("answer", answer.meta.id.clone());
        }
        if volatile_response {
            row.0.insert("volatile", true);
        }
        if target == Status::Failed && task.status() == Status::Working {
            return self.write_failure(db, task, row, next).await.map(|_| None);
        }
        let root = &chain[0];
        let forward = if chain.len() > 1
            && task.delegation.get().is_some()
            && root.database_registration.get()
            && (target == Status::InputRequired || task.status() == Status::InputRequired)
        {
            let incoming = (target == Status::InputRequired)
                .then(|| (task.as_ref(), events.last().unwrap().as_ref()));
            self.store
                .borrow()
                .prepare_forward(root, false, incoming, |source| {
                    source.task.id == task.task.id
                })?
        } else {
            None
        };
        let id = uuid::Uuid::new_v4();
        let extract = row.0.get("extractions").is_some();
        let relay = self.write_branch(db, root, vec![row], forward, id).await?;
        next.publish(task, id);
        if extract {
            self.extraction.enqueue(&task.task.id);
        }
        Ok(relay)
    }

    // The question and its public projection share one commit, including a switch to the next sibling.
    async fn write_branch(
        &self,
        db: &Database,
        root: &Rc<RegisteredTask>,
        mut rows: Vec<Row>,
        forward: Option<events::Forward>,
        id: uuid::Uuid,
    ) -> Result<Option<Relay>, AgentError> {
        let Some(plan) = forward else {
            Self::write_transitions(db, rows, id).await?;
            return Ok(None);
        };
        let (mut row, next) =
            self.transition_row(std::slice::from_ref(root), plan.target, &plan.events, None)?;
        if let Some(resume) = plan.resume {
            row.0.insert("resume", resume.as_str().to_owned());
        }
        rows.push(row);
        root.changing.set(true);
        let result = Self::write_transitions(db, rows, id).await;
        if root.finishing.get() {
            self.store.borrow().stop_ready.notify_one();
        }
        if let Err(error) = result {
            root.changing.set(false);
            self.store.borrow().wake.notify_one();
            return Err(error);
        }
        next.publish(root, id);
        Ok(Some((root.clone(), plan)))
    }

    async fn write_transitions(
        db: &Database,
        rows: Vec<Row>,
        id: uuid::Uuid,
    ) -> Result<(), AgentError> {
        let (ops, expected): (Vec<_>, _) = rows
            .into_iter()
            .map(|(op, expected)| (Value::Object(op), expected))
            .unzip();
        let mut params = Object::new();
        params.insert("transitions", Value::Array(ops.into()));
        writes::commit_with_id(
            db,
            include_str!("../../../asset/persistence/transition.surql"),
            params,
            expected,
            id,
        )
        .await
    }

    pub(super) fn transition_row(
        &self,
        chain: &[Rc<RegisteredTask>],
        target: Status,
        events: &[Arc<crate::Event>],
        outcome: Option<&Outcome>,
    ) -> Result<(Row, TaskRevision), AgentError> {
        let task = chain.last().expect("task lineage");
        let head = TaskRevision::current(task)?;
        let previous = head.seq;
        let prior = previous
            .checked_sub(1)
            .and_then(|i| task.at(i))
            .ok_or_else(events::invalid_state)?;
        // Joining descendants flushes the reply and accumulated events without a public status change.
        let last = events
            .last()
            .cloned()
            .or_else(|| task.at(task.len() - 1))
            .ok_or_else(events::invalid_state)?;
        let seq = task.len() + events.len();
        let mut params = Object::new();
        params.insert("tid", task.task.id.clone());
        params.insert("owner", task.task.owner_id.clone());
        let mut next = TaskRevision {
            revision: head.revision + 1,
            seq,
            internal: head.internal,
            status: target,
        };
        let subject = self.task_subject(task);
        params.insert("subject", subject.clone());
        params.insert("executor", task.executor_id().to_owned());
        params.insert("cid", task.task.context_id.clone());
        params.insert("previous_seq", head.last_seq() as i64);
        params.insert("previous_id", prior.meta.id.clone());
        params.insert("previous_kind", prior.meta.kind.clone());
        if matches!(
            head.status,
            Status::InputRequired | Status::ApprovalRequired
        ) {
            let wait = task
                .at(task.phase_id.get())
                .ok_or_else(events::invalid_state)?;
            params.insert("wait_id", wait.meta.id.clone());
        }
        params.insert("previous_time", prior.meta.timestamp as i64);
        params.insert("previous_status", head.status.as_str().to_owned());
        params.insert("revision", head.revision as i64);
        params.insert("position", task.submission.get() as i64);
        params.insert("assigned", task.executor.get().is_some());
        params.insert("status", target.as_str().to_owned());
        if let Some(at) = task.started_at.get() {
            params.insert("started", at as i64);
        }
        if matches!(target, Status::InputRequired | Status::ApprovalRequired)
            && let Some(expires) = last.data["expiresAt"].as_u64()
        {
            params.insert("expires", expires as i64);
        }
        params.insert("at", last.meta.timestamp as i64);
        params.insert("usage", task.usage());
        if let Some(mut remote) = crate::registry::recovery::RemoteState::capture(task) {
            if outcome.is_some() {
                remote.observe = false;
                if remote.cancel.as_deref() == Some("pending") {
                    remote.cancel = Some(
                        match target {
                            Status::Canceled => "confirmed",
                            Status::Completed | Status::Rejected => "rejected",
                            _ => "unknown",
                        }
                        .into(),
                    );
                }
            }
            params.insert("remote", json!(remote));
        }
        let now = std::time::Instant::now();
        params.insert("ancestors", ancestors(chain, now));
        let classes = match outcome {
            Some(Outcome::Completed(event)) => {
                params.insert("result_id", event.meta.id.clone());
                let pending = self.plan_extraction(task);
                if !pending.is_empty() {
                    params.insert("extractions", json!(pending));
                }
                None
            }
            Some(Outcome::Failed(_, error)) => {
                let event = if events.is_empty() {
                    task.at(seq - 2).ok_or_else(events::invalid_state)?
                } else {
                    events[events.len() - 2].clone()
                };
                if event.meta.kind != "error" {
                    return Err(events::invalid_state());
                }
                params.insert("error_id", event.meta.id.clone());
                Some(error.classes())
            }
            _ => None,
        };
        let mut rows = Vec::new();
        let mut prompt_ids = Vec::new();
        let prompt = task.prompt.borrow();
        let answer_as_tool = events.iter().any(|e| e.meta.kind == "toolResult");
        if outcome.is_none() {
            let elapsed = task.budget.borrow().elapsed(now);
            params.insert(
                "continuation",
                json!({
                    "remaining": prompt.pending.as_ref().map(|calls| calls.len()),
                    "mcp": prompt.mcp,
                    "input_after": task.input_after.borrow().is_some(),
                    "elapsed_ms": elapsed.as_millis(),
                    "window": task.window.borrow().as_ref(),
                }),
            );
            if let Some(value) = task.deferred_reply.borrow().as_ref() {
                params.insert("deferred", value.clone());
            }
            if prompt.approval.is_some() {
                params.insert("keep_approval", true);
            }
        }
        for (index, event) in (previous..task.len())
            .map(|i| task.at(i).unwrap())
            .chain(events.iter().cloned())
            .enumerate()
        {
            let mut row = Object::new();
            let meta = &event.meta;
            if meta.kind == "message" && !answer_as_tool && event.data["message"]["role"] == "user"
            {
                prompt_ids.push(meta.id.clone());
            }
            let mut data = if crate::reserved(&meta.kind) {
                event.data.clone()
            } else {
                json!({"value":event.data})
            };
            if meta.kind == "error" && data["fatal"] == true {
                data["classes"] = json!(classes);
            }
            row.insert("data", data);
            row.insert("id", meta.id.clone());
            row.insert("agent", meta.agent_id.clone());
            row.insert("kind", meta.kind.clone());
            let position = previous + index + 1;
            row.insert("seq", (position + next.internal) as i64);
            row.insert("visibility", "public".to_owned());
            row.insert("at", meta.timestamp as i64);
            row.insert("parts", Value::Array(attachments(&event).into()));
            rows.push(Value::Object(row));

            // Include answers prepared by task.send() before they enter the live prompt.
            let (kind, data) = match meta.kind.as_str() {
                "toolResult" => ("message", tool_message(&event.data)),
                "usage" | "contextCompacted" => {
                    let Some(data) = prompt.internal.get(&position) else {
                        continue;
                    };
                    let kind = if meta.kind == "usage" {
                        "message"
                    } else {
                        "contextCompacted"
                    };
                    (kind, data.as_ref().clone())
                }
                _ => continue,
            };
            next.internal += 1;
            if kind == "message" {
                prompt_ids.push(format!("i{}", meta.id));
            }
            let mut row = Object::new();
            row.insert("visibility", "internal".to_owned());
            row.insert("seq", (position + next.internal) as i64);
            row.insert("id", format!("i{}", meta.id));
            row.insert("agent", meta.agent_id.clone());
            row.insert("at", meta.timestamp as i64);
            row.insert("kind", kind.to_owned());
            row.insert("data", data);
            row.insert("parts", Value::Array(Vec::<Value>::new().into()));
            rows.push(Value::Object(row));
        }
        let expected = writes::expected(
            task,
            &subject,
            task.executor.get().map(String::as_str),
            next,
        );
        params.insert("prompt", json!(prompt_ids));
        params.insert("last", next.last_seq() as i64);
        params.insert("events", Value::Array(rows.into()));
        Ok(((params, expected), next))
    }
}

fn ancestors(chain: &[Rc<RegisteredTask>], now: std::time::Instant) -> serde_json::Value {
    serde_json::Value::Array(
        chain
            .windows(2)
            .map(|pair| {
                json!({
                    "id":pair[0].task.id, "child":pair[1].task.id, "usage":pair[0].usage(),
                    "elapsed_ms":pair[0].budget.borrow().elapsed(now).as_millis()
                })
            })
            .collect(),
    )
}

pub(super) fn tool_message(data: &serde_json::Value) -> serde_json::Value {
    let mut message = json!({"role":"tool","toolCallId":data["toolCallId"]});
    if data["sensitive"] == true {
        message["sensitive"] = true.into();
    } else {
        let result = &data["result"];
        message["content"] = match result.as_str() {
            Some(text) => text.into(),
            None => result.to_string().into(),
        };
    }
    json!({"requestId":data["requestId"],"callId":data["callId"],"message":message})
}
