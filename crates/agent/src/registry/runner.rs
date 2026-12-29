use super::{
    Agent,
    events::{Command, RegisteredTask},
    hooks::Operation,
    host::{Host, ToolCall},
    limits::Step,
    startup::Stage,
};
use crate::Action;
use crate::{
    execution::{ExecutionContext, Stop},
    registry::errors::AgentError,
    tools::{Annotations, CallResult, next_id},
};
use futures_util::stream::{FuturesUnordered, StreamExt};
use inference::llm::Message;
use serde_json::{Value, json};
use std::rc::Rc;

pub(super) enum Turn {
    Park,
    Reply(Value),
    Wait(Box<Command>),
}

impl super::Registry {
    pub async fn run(&self, host: &impl Host, stop: &tokio::sync::watch::Receiver<bool>) {
        let store = &self.store;
        let wake = store.borrow().wake.clone();
        let mut running = FuturesUnordered::new();
        let mut starting = FuturesUnordered::new();
        let mut inputs = FuturesUnordered::new();
        let mut expirations = FuturesUnordered::new();
        let mut cancels = FuturesUnordered::new();
        let cleanup = self.maintain_records(host.memories());
        let extract = self.extract_memory(host);
        tokio::pin!(cleanup, extract);
        loop {
            self.release_orphans();
            for task in store.borrow().pending_cancels.take() {
                let remote = &self.remotes[task.executor_id()];
                cancels.push(remote.cancel(self, task));
            }
            let pending = store.borrow().pending_inputs.take();
            for action in pending {
                if let super::events::InputWrite::Start(root, _) = &action
                    && matches!(
                        self.stage(&root.task.owner_id),
                        Stage::Forking | Stage::Starting
                    )
                {
                    store.borrow().pending_inputs.borrow_mut().push(action);
                    continue;
                }
                let mut job = Box::pin(self.handle_input(action));
                if futures_util::poll!(&mut job).is_pending() {
                    inputs.push(job);
                }
            }
            for start in store.borrow_mut().pending_starts() {
                starting.push(async move { start.start(host, self, stop).await });
            }
            let owners: Vec<_> = store.borrow().queues.borrow().keys().cloned().collect();
            for id in owners {
                let stage = self.stage(&id);
                if matches!(stage, Stage::Forking | Stage::Starting) {
                    continue;
                }
                while let Some(task) = store.borrow().next_ready(&id) {
                    if stage == Stage::Denied {
                        let _ = store
                            .borrow()
                            .transition(&task, Command::Reject("AGENT_START_DENIED"));
                        continue;
                    }
                    let Some(caller) = task.execution_caller() else {
                        store.borrow().cancel(task);
                        continue;
                    };
                    let first = task.started_at.get().is_none();
                    let (limiter, deadline) = store.borrow().deadline(&task);
                    let scope = ExecutionContext::root(caller.clone()).child(Some(deadline));
                    // Reserve capacity before yielding to the database. Other queues can still run.
                    let durable_start = task.status() == crate::Status::Submitted
                        && task.database_registration.get()
                        && self.system_database.is_some();
                    if durable_start {
                        if store.borrow().check_event_space(&task, 1).is_err() {
                            continue;
                        }
                        task.starting.set(true);
                    } else if store
                        .borrow()
                        .transition(&task, Command::Start(scope.clone()))
                        .is_err()
                    {
                        if task.outcome().is_some() {
                            continue;
                        }
                        break;
                    }
                    running.push(async move {
                        if durable_start {
                            let started = self.persist_start(&task).await;
                            task.starting.set(false);
                            if task.finishing.get() {
                                store.borrow().stop_ready.notify_one();
                            }
                            if task.outcome().is_some() {
                                return;
                            }
                            if let Err(error) = started.and_then(|at| {
                                // Mirror the committed start before cancellation or run_turn's access check.
                                store.borrow().transition_at(
                                    &task,
                                    Command::Start(scope.clone()),
                                    Some(at),
                                )
                            }) {
                                task.fail(crate::Status::Failed, error);
                                store.borrow().cancel_children(task);
                                return;
                            }
                        }
                        if task.finishing.get() {
                            return;
                        }
                        let phase = task.phase_id.get();
                        let result = scope.run(self.run_turn(host, &task, first)).await;
                        if matches!(result, Err(Stop::Deadline)) && task.outcome().is_none() {
                            store.borrow().fail_limit(&limiter, "TIME_LIMIT");
                        }
                        let mut reply = match result {
                            Ok(Ok(Some(Turn::Reply(value)))) => Some(Ok(value)),
                            Ok(Ok(Some(Turn::Park))) => {
                                if let Err(error) = self.park(&task).await
                                    && task.fail(crate::Status::Failed, error)
                                {
                                    store.borrow().cancel_children(task.clone());
                                }
                                None
                            }
                            Ok(Ok(Some(Turn::Wait(command)))) => {
                                if let Err(error) = self.change_phase(&task, *command).await {
                                    if task.fail(crate::Status::Failed, error) {
                                        store.borrow().cancel_children(task.clone());
                                    }
                                }
                                None
                            }
                            Ok(Err(error)) => Some(Err(error)),
                            _ => None,
                        };
                        if let Some(error) = task.pending_failure.take() {
                            task.finishing.set(false);
                            reply = Some(Err(*error));
                        }
                        if let Some(reply) = reply {
                            self.finish_turn(&task, phase, reply).await;
                        }
                        if let Some(mut after) = task.take_run_observers() {
                            // Keep afterRun behind the queued onCancel notification.
                            if task.status() == crate::Status::Canceled {
                                after.enqueue_remaining();
                                return;
                            }
                            // The task scope is closed. Observers have their own execution timeout.
                            let _ = ExecutionContext::root(scope.access.clone())
                                .run(host.observe(after))
                                .await;
                        }
                    });
                }
            }
            let expiry = store.borrow().next_expiry();
            tokio::select! {
                Some((task,phase))=async {
                    let (at,task,phase)=expiry?;
                    tokio::time::sleep_until(at).await;
                    Some((task,phase))
                } => {
                    // Reserve the phase before the next timer scan.
                    let mut work = Box::pin(async move { self.expire_wait(&task, phase).await });
                    if futures_util::poll!(&mut work).is_pending() {
                        expirations.push(work);
                    }
                }
                ()=wake.notified()=>{},
                ()=&mut extract=>unreachable!("memory worker exited"),
                ()=&mut cleanup=>unreachable!("record maintenance exited"),
                Some(())=expirations.next(),if !expirations.is_empty()=>{},
                Some(())=inputs.next(),if !inputs.is_empty()=>{},
                Some(())=cancels.next(),if !cancels.is_empty()=>{},
                Some(())=starting.next(),if !starting.is_empty()=>{},
                Some(())=running.next(),if !running.is_empty()=>{}
            }
        }
    }
    async fn run_turn(
        &self,
        host: &impl Host,
        task: &Rc<RegisteredTask>,
        first: bool,
    ) -> Result<Option<Turn>, AgentError> {
        let store = &self.store;
        let agent = self.live(task.executor_id())?;
        self.check_run(task, &agent)?;
        // Waiting tasks need their dialogue only when execution resumes.
        if task.database_registration.get()
            && task.executor_id() == task.task.owner_id
            && (first || task.prompt.borrow().history_until.is_some())
        {
            let history = self.dialogue(task).await?;
            self.check_run(task, &agent)?;
            let mut prompt = task.prompt.borrow_mut();
            prompt.history = history;
            prompt.history_until = None;
        }
        if first {
            if task.executor_id() != task.task.owner_id {
                let owner = self.live(&task.task.owner_id)?;
                if let Some(mut after) = self
                    .before_agent_call(host, &owner, task, &task.task.id, Operation::Delegate)
                    .await?
                {
                    after.started = true;
                    after.outcome(Ok((&json!({"executorId":task.executor_id()}), "success")));
                    host.observe(after).await;
                }
            }
            self.before_agent_call(host, &agent, task, &task.task.id, Operation::Run)
                .await?;
        }
        let input_after = task.input_after.take();
        if let Some(after) = input_after {
            task.guard_hooks()?;
            host.observe(after).await;
        }
        while task.deferred_reply.borrow().is_none() {
            if store.borrow().forward_input(task, true)? {
                return Ok(None);
            }
            if task.pause_requested.get() {
                return Ok(Some(Turn::Wait(Box::new(Command::Pause))));
            }
            let mut step = Step::begin(&store.borrow(), task)?;
            let request_id = format!("{}-r{}", task.task.id, task.budget.borrow().steps);
            let mut after = if task.prompt.borrow().pending.is_some() || task.remote_observe.get() {
                task.step_after.take()
            } else {
                self.before_agent_call(host, &agent, task, &request_id, Operation::Step)
                    .await?
            };
            self.check_run(task, &agent)?;
            if let Some(observer) = &mut after {
                observer.started = true;
            }
            let remote = self.remotes.get(task.executor_id());
            let result = if let Some(remote) = remote {
                remote.send(self, &step).await
            } else {
                self.run_step(host, &agent, &mut step, &request_id).await
            };
            if task.prompt.borrow().pending.is_some() {
                task.step_after.set(after);
                return result;
            }
            if let Some(mut observer) = after {
                match &result {
                    Ok(reply) => observer.outcome(Ok((
                        &json!({"final":matches!(reply,Some(Turn::Reply(_)))}),
                        "success",
                    ))),
                    Err(error) => observer.outcome(Err(&error.code)),
                }
                // A limit may have canceled this scope. Drop queues the recorded outcome.
                if task.outcome().is_none() {
                    host.observe(observer).await;
                }
            }
            match result? {
                Some(Turn::Reply(reply)) => {
                    task.deferred_reply.replace(Some(reply));
                }
                None if remote.is_none() => continue,
                other => return Ok(other),
            }
        }
        // Keep the result while descendants still need the tree's budget and execution slots.
        if task.has_delegates() {
            return Ok(Some(Turn::Park));
        }
        Ok(task.deferred_reply.take().map(Turn::Reply))
    }

    async fn run_step(
        &self,
        host: &impl Host,
        agent: &Agent,
        step: &mut Step,
        request_id: &str,
    ) -> Result<Option<Turn>, AgentError> {
        let store = &self.store;
        // A restored approval can lead straight to a tool call, without another model request.
        step.prepare_tools(host, &self.tools, &agent.tools).await?;
        let pending = step.active()?.prompt.borrow_mut().pending.take();
        let mut calls = if let Some(pending) = pending {
            pending
        } else {
            match self.generate_action(host, agent, step, request_id).await? {
                Action::Finish(reply) => return Ok(Some(Turn::Reply(reply))),
                Action::Tools { content, calls } => {
                    // Even a denied batch supersedes the last generation.
                    step.active()?.invalidate_continuation()?;
                    step.append_tool_message(Message::Calls {
                        content,
                        calls: calls.clone(),
                    })?;
                    calls.into_iter()
                }
            }
        };
        let task = step.active()?;
        while let Some(call) = calls.as_slice().first() {
            self.check_run(task, agent)?;
            let resume = task.prompt.borrow_mut().approval.take();
            let resuming = resume.is_some();
            let (call_id, mut hooks, allow) = if let Some((item, hooks)) = resume {
                (
                    item.event.data["callId"].as_str().unwrap().to_owned(),
                    hooks,
                    item.status.get() == "approved",
                )
            } else {
                step.tool(&store.borrow())?;
                (next_id(), Default::default(), true)
            };
            let mut data = json!({"requestId":request_id,"callId":call_id,"toolCallId":call.id,"name":call.name,"attempt":1});
            let sensitive = Annotations::for_tool(&self.tools, &call.name).sensitive;
            if sensitive {
                data["sensitive"] = true.into();
            }
            let args = Value::Object(call.arguments.clone());
            if !resuming {
                let mut event = data.clone();
                if !sensitive {
                    event["arguments"] = args.clone();
                }
                store.borrow().record(task, "toolCall", event)?;
                // A later call in the same model response may follow a restored wait.
                if agent
                    .tools
                    .tool_hooks(self.tools.get(&call.name), Some(task.as_ref()), false)
                    .any(|h| h.point == crate::hooks::Point::BeforeTool)
                {
                    task.guard_hooks()?;
                }
            }
            let mut result_limit = None;
            if allow
                && (matches!(
                    call.name.as_str(),
                    crate::tools::ARTIFACT_READ | crate::tools::ARTIFACT_LIST
                ) || crate::tools::memory::READ.contains(&call.name.as_str()))
            {
                result_limit =
                    Some(step.tool_result_limit(self, &call.id, &calls.as_slice()[1..])?);
            }
            let result = if allow {
                host.call_tool(
                        ToolCall {
                            selection: &agent.tools,
                            name: &call.name,
                            args: &args,
                            task_id: &task.task.id,
                            call_id: call_id.clone(),
                            result_limit,
                        },
                        &mut hooks,
                        async || {
                            store.borrow().start_tool(task, &data)?;
                            if let Err(error) = self
                                .persist_call(
                                    task,
                                    json!({"id":call_id, "name":call.name, "tool":call.id, "approved":resuming}),
                                )
                                .await
                            {
                                task.active_tool.take();
                                store.borrow().fail_execution(task, &error);
                                return Err(error);
                            }
                            step.active()?;
                            self.check_run(task, agent)
                        },
                    )
                    .await
            } else {
                Err(AgentError::new(
                    crate::registry::errors::Kind::Tool,
                    "TOOL_ACCESS_DENIED",
                    "tool",
                    "Approval not granted",
                ))
            };
            step.active()?;
            let result = match result {
                Ok(CallResult::Approval(reason)) => {
                    data["arguments"] = args;
                    data["reason"] = reason.into();
                    task.prompt.borrow_mut().pending = Some(calls);
                    return Ok(Some(Turn::Wait(Box::new(Command::RequireApproval(
                        task.phase_id.get(),
                        data,
                        agent.approval_timeout_ms,
                        hooks,
                    )))));
                }
                Ok(CallResult::Input) => {
                    data["question"] = args["question"].clone();
                    if let Some(options) = args.get("options") {
                        data["options"] = options.clone();
                    }
                    calls.next();
                    // An empty tail still closes this step after the input observer runs.
                    task.prompt.borrow_mut().pending = Some(calls);
                    task.input_after.replace(hooks.after);
                    return Ok(Some(Turn::Wait(Box::new(Command::RequireInput(
                        task.phase_id.get(),
                        data,
                    )))));
                }
                Ok(CallResult::Ready(output)) => Ok(output),
                Err(error) => Err(error),
            };
            let call = calls.next().unwrap();
            let after = hooks.finish(result.as_ref().map_err(|e| e.code.as_ref()));
            let mut failure = result.as_ref().err().map(|error| error.code.clone());
            let mut value = match result {
                Ok(output) => {
                    if output.outcome == "success"
                        && crate::tools::memory::READ.contains(&call.name.as_str())
                        && let Some(id) = args["memory"].as_str()
                    {
                        task.prompt.borrow_mut().memory_reads.insert(id.to_owned());
                    }
                    if sensitive || output.outcome == "responded" {
                        data["outcome"] = output.outcome.into();
                    }
                    output.value
                }
                Err(error)
                    if matches!(
                        error.code.as_ref(),
                        "TOOL_TIMEOUT"
                            | "TOOL_CANCELLED"
                            | "TOOL_INVALID_RESULT"
                            | "UNKNOWN_TOOL_RESULT"
                    ) && task.active_tool.borrow().is_some() =>
                {
                    return Err(super::events::unknown_tool_result());
                }
                Err(error) => {
                    if sensitive {
                        data["error"] = json!({"code":error.code});
                    }
                    json!({"error":{"code":error.code}})
                }
            };
            // The handler has returned. A later artifact or prompt failure is not an unknown call.
            let started = task.active_tool.take().is_some();
            let mut content = match &value {
                Value::String(s) => s.clone(),
                _ => value.to_string(),
            };
            if content.len() > crate::limits::MIN_TOOL_RESULT_BYTES as usize {
                let limit = match result_limit {
                    Some(bytes) => bytes,
                    None => step.tool_result_limit(self, &call.id, calls.as_slice())?,
                };
                if content.len() > limit {
                    // An artifact operation must never create a second artifact for its response.
                    value = if sensitive
                        || (call.name != crate::tools::REQUEST_INPUT
                            && crate::tools::builtin(&call.name).is_some())
                    {
                        failure = Some("TOOL_RESULT_TOO_LARGE".into());
                        if sensitive {
                            data["error"] = json!({"code":"TOOL_RESULT_TOO_LARGE"});
                        }
                        json!({"error":{"code":"TOOL_RESULT_TOO_LARGE"}})
                    } else {
                        self.save_tool_result(task, &call_id, content, !value.is_string(), limit)
                            .await?
                    };
                    step.active()?;
                    content = value.to_string();
                }
            }
            if !sensitive {
                data["result"] = value;
            }
            store.borrow().record(task, "toolResult", data)?;
            step.append_tool_message(Message::Tool {
                id: call.id,
                content,
            })?;
            if started {
                self.persist_call(
                    task,
                    json!({
                        "id":call_id, "remaining":calls.len(), "failure":failure,
                    }),
                )
                .await?;
                step.active()?;
                task.save_result(calls.as_slice().is_empty())?;
            }
            if let Some(hook) = after {
                if !started {
                    task.guard_hooks()?;
                }
                host.observe(hook).await;
                step.active()?;
            }
        }
        Ok(None)
    }
}
