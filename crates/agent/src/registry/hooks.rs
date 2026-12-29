use super::{Agent, events::RegisteredTask, limits::Step};
use crate::{
    access::Access,
    execution::ExecutionContext,
    hooks::{Hook, Observers, Point, Queue, now},
    registry::errors::AgentError,
    tools::Selection,
};
use serde_json::{Value, json};
use std::rc::Rc;

pub(super) struct Transitions {
    hooks: Vec<Hook>,
    creator: Access,
    executor: Access,
    model: String,
    queue: Queue,
}

impl RegisteredTask {
    // Rollback and suspension discard local handles without reporting a task cancellation.
    pub(super) fn discard_observers(&self) {
        self.transitions.take();
        if let Some(after) = self.run_after.take() {
            after.discard();
        }
        if let Some(after) = self.step_after.take() {
            after.discard();
        }
        if let Some(after) = self.input_after.take() {
            after.discard();
        }
        if let Some((_, hooks)) = self.prompt.borrow_mut().approval.take()
            && let Some(after) = hooks.after
        {
            after.discard();
        }
    }

    fn hook_event(
        &self,
        agent: &Agent,
        access: &Access,
        id: &str,
        before: Point,
        operation: Operation<'_>,
    ) -> Value {
        let mut event = json!({
            "name":before.name(), "phase":"before", "id":format!("{id}:{}",before.name()),
            "timestamp":now(), "executionId":self.task.id, "subject":access.subject,
            "metadata":{}, "task":{"id":self.task.id},
            "agent":{"id":access.subject.strip_prefix("agent:")}, "model":{"id":agent.model}
        });
        if matches!(operation, Operation::Delegate) {
            event["target"] = json!({"id":self.executor_id()});
        } else if !matches!(operation, Operation::Run) {
            event["requestId"] = id.into();
            event["step"] = self.budget.borrow().steps.into();
        }
        if let Operation::Model {
            stream,
            messages,
            options,
        } = operation
        {
            event["stream"] = stream.into();
            event["messageCount"] = messages.into();
            event["maxTokens"] = options["maxTokens"].clone();
            event["toolCount"] = options["tools"].as_array().map_or(0, Vec::len).into();
        }
        event
    }

    pub(super) fn restore_tool_observers(
        &self,
        agent: &Agent,
        caller: &Access,
        tools: &crate::tools::Registry,
        queue: &Queue,
        input_after: bool,
    ) -> crate::Result<()> {
        let events = self.snapshot();
        let event = events
            .iter()
            .rfind(|e| e.meta.kind == "toolCall")
            .ok_or(crate::Error::PendingCall)?;
        let data = &event.data;
        let id = data["name"].as_str().ok_or(crate::Error::ToolName)?;
        let call_id = data["callId"].as_str().ok_or(crate::Error::CallId)?;
        let args = &data["arguments"];
        if !(args.is_object()
            && data["sensitive"] != true
            && agent.tools.contains(id)
            && self.task.tools.iter().any(|name| name == id))
        {
            return Err(crate::Error::InvalidTool);
        };
        let mut prompt = self.prompt.borrow_mut();
        let result = if input_after {
            if !(prompt.approval.is_none()
                && prompt.pending.is_some()
                && id == crate::tools::REQUEST_INPUT)
            {
                return Err(crate::Error::InputObserver);
            };
            let input = events
                .iter()
                .rfind(|e| e.meta.kind == "inputRequired" && e.data["callId"] == call_id)
                .ok_or(crate::Error::InputRequest)?;
            if !(input.data["toolCallId"] == data["toolCallId"]) {
                return Err(crate::Error::InputMismatch);
            }
            events
                .iter()
                .rfind(|e| e.meta.kind == "toolResult" && e.data["callId"] == call_id)
                .map(|e| &e.data["result"])
        } else {
            let (item, _) = prompt.approval.as_ref().ok_or(crate::Error::ToolApproval)?;
            if !(item.event.data["callId"] == call_id
                && item.event.data["toolCallId"] == data["toolCallId"]
                && item.event.data["name"] == id
                && item.event.data["arguments"] == *args)
            {
                return Err(crate::Error::ApprovedMismatch);
            };
            None
        };
        let (_, after) = agent.tools.tool_event(
            tools.get(id),
            id,
            args,
            Some(self),
            call_id,
            &agent.tools.access(caller),
            queue,
        );
        if let Some((_, hooks)) = prompt.approval.as_mut() {
            hooks.after = after;
        } else {
            let mut observer = after.ok_or(crate::Error::MissingObserver)?;
            if let Some(result) = result {
                observer.outcome(Ok((result, "success")));
            }
            self.input_after.replace(Some(observer));
        }
        Ok(())
    }

    pub(super) fn restore_observers(&self, agent: &Agent, caller: &Access, queue: &Queue) {
        let Selection::Agent { hooks, .. } = &agent.tools else {
            unreachable!()
        };
        let handlers = self.hooks.iter().chain(hooks.iter());
        if !handlers
            .clone()
            .any(|h| matches!(h.point, Point::AfterRun | Point::AfterStep))
        {
            return;
        }
        let access = agent.tools.access(caller);
        let restore = |id: &str, before, after, op| {
            let event = self.hook_event(agent, &access, id, before, op);
            let mut observer =
                Observers::prepare(after, handlers.clone(), id, &event, &access, queue)?;
            observer.started = true;
            Some(observer)
        };
        self.run_after.set(
            restore(
                &self.task.id,
                Point::BeforeRun,
                Point::AfterRun,
                Operation::Run,
            )
            .map(Box::new),
        );
        if self.prompt.borrow().pending.is_some() || self.remote_observe.get() {
            let id = format!("{}-r{}", self.task.id, self.budget.borrow().steps);
            self.step_after.set(restore(
                &id,
                Point::BeforeStep,
                Point::AfterStep,
                Operation::Step,
            ));
        }
    }

    pub fn bind_transitions(&self, agent: &Agent, creator: &Access, queue: &Queue) {
        let Selection::Agent {
            executor, hooks, ..
        } = &agent.tools
        else {
            unreachable!("validated agent tools")
        };
        let hooks: Vec<_> = self
            .hooks
            .iter()
            .chain(hooks.iter())
            .filter(|h| matches!(h.point, Point::OnPause | Point::OnResume | Point::OnCancel))
            .cloned()
            .collect();
        if hooks.is_empty() {
            self.transitions.take();
        } else {
            self.transitions.replace(Some(Box::new(Transitions {
                hooks,
                creator: creator.clone(),
                executor: executor.clone(),
                model: agent.model.clone(),
                queue: queue.clone(),
            })));
        }
    }

    pub(super) fn notify_transition(&self, previous: crate::Status, event: &crate::Event) {
        use crate::Status::*;
        let point = match (previous, self.status()) {
            (_, Paused) => Point::OnPause,
            (Paused, Submitted | Working) => Point::OnResume,
            (_, Canceled) => Point::OnCancel,
            _ => return,
        };
        let bindings = self.transitions.borrow();
        let Some(binding) = bindings.as_ref() else {
            return;
        };
        if !binding.hooks.iter().any(|h| h.point == point) {
            return;
        }
        // A task can be canceled before submission, when it has no runner or caller yet.
        let access = self
            .execution_caller()
            .unwrap_or(&binding.creator)
            .delegate(&binding.executor);
        let snapshot = json!({
            "eventId":event.meta.id, "timestamp":event.meta.timestamp,
            "executionId":self.task.id, "subject":access.subject, "metadata":{},
            "task":{"id":self.task.id}, "agent":{"id":self.executor_id()}, "model":{"id":binding.model},
            "previousStatus":previous.as_str(), "status":self.status().as_str(), "usage":self.usage()
        });
        if let Some(mut observers) = Observers::prepare(
            point,
            binding.hooks.iter(),
            &event.meta.id,
            &snapshot,
            &access,
            &binding.queue,
        ) {
            observers.enqueue_remaining();
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Operation<'a> {
    Delegate,
    Run,
    Step,
    Model {
        stream: bool,
        messages: usize,
        options: &'a Value,
    },
}

impl super::Registry {
    pub(super) async fn before_agent_call(
        &self,
        host: &impl super::host::Host,
        agent: &Agent,
        task: &Rc<RegisteredTask>,
        id: &str,
        operation: Operation<'_>,
    ) -> Result<Option<Observers>, AgentError> {
        let Selection::Agent {
            executor, hooks, ..
        } = &agent.tools
        else {
            unreachable!("validated agent tools")
        };
        let (before, after) = match operation {
            Operation::Delegate => (Point::BeforeDelegate, Point::AfterDelegate),
            Operation::Run => (Point::BeforeRun, Point::AfterRun),
            Operation::Step => (Point::BeforeStep, Point::AfterStep),
            Operation::Model { .. } => (Point::BeforeModel, Point::AfterModel),
        };
        let handlers = hooks.iter().chain(&task.hooks);
        if !handlers
            .clone()
            .any(|h| h.point == before || h.point == after)
        {
            return Ok(None);
        }
        let phase = task.phase_id.get();
        let _admission = matches!(operation, Operation::Run | Operation::Delegate)
            .then(|| Step::admission(&self.store.borrow(), task));
        let mut scope = ExecutionContext::current();
        if !matches!(operation, Operation::Delegate) {
            scope.access = scope.access.delegate(executor);
        }
        if matches!(operation, Operation::Delegate) || handlers.clone().any(|h| h.point == before) {
            task.guard_hooks()?;
        }
        let event = task.hook_event(agent, &scope.access, id, before, operation);
        let mut observers = Observers::prepare(
            after,
            task.hooks.iter().chain(hooks.iter()),
            id,
            &event,
            &scope.access,
            host.notifications(),
        );
        // Run observers outlive the current execution scope, including a failed admission.
        if matches!(operation, Operation::Run) {
            task.run_after.set(observers.take().map(Box::new));
        }
        for hook in handlers.filter(|h| h.point == before) {
            if !host.allow(hook, &scope, &event).await {
                let error = match operation {
                    Operation::Delegate => AgentError::new(
                        crate::registry::errors::Kind::Agent,
                        "DELEGATE_ACCESS_DENIED",
                        "agent",
                        "Delegation denied",
                    ),
                    Operation::Run => AgentError::new(
                        crate::registry::errors::Kind::Agent,
                        "RUN_ACCESS_DENIED",
                        "agent",
                        "Run denied",
                    ),
                    Operation::Step => AgentError::new(
                        crate::registry::errors::Kind::Agent,
                        "STEP_ACCESS_DENIED",
                        "agent",
                        "Step denied",
                    ),
                    Operation::Model { .. } => agent.model_error("MODEL_ACCESS_DENIED"),
                };
                if let Some(mut observers) = observers {
                    observers.outcome(Err(&error.code));
                    host.observe(observers).await;
                }
                return Err(error);
            }
            task.check_phase(phase)?;
        }
        if matches!(operation, Operation::Run)
            && let Some(mut after) = task.run_after.take()
        {
            after.started = true;
            task.run_after.set(Some(after));
        }
        Ok(observers)
    }
}
