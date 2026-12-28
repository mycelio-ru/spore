use super::{
    Agent,
    events::{Command, RegisteredTask},
    hooks::Operation,
    limits::Step,
    startup::Stage,
};
use crate::{
    Runtime,
    bindings::Resources,
    error::SporeError,
    execution::{ExecutionContext, Stop},
    tools::{Annotations, CallResult, Calls},
};
use agent::Action;
use futures_util::stream::{FuturesUnordered, StreamExt};
use llm::Message;
use serde_json::{Value, json};
use std::rc::Rc;
use tokio::sync::watch;

pub(super) enum Turn {
    Park,
    Reply(Value),
    Wait(Box<Command>),
}

impl Runtime {
    pub(crate) async fn run_agents(&self, resources: &Resources, stop: watch::Receiver<bool>) {
        let store = &resources.agents.store;
        let wake = store.borrow().wake.clone();
        let mut running = FuturesUnordered::new();
        let mut starting = FuturesUnordered::new();
        let mut inputs = FuturesUnordered::new();
        let mut expirations = FuturesUnordered::new();
        let mut cancels = FuturesUnordered::new();
        let cleanup = resources
            .agents
            .maintain_records(resources.shared.memories.as_deref());
        let extract = self.extract_memory(resources);
        tokio::pin!(cleanup, extract);
        loop {
            resources.agents.release_orphans();
            for task in store.borrow().pending_cancels.take() {
                let remote = &resources.agents.remotes[task.executor_id()];
                cancels.push(remote.cancel(&resources.agents, task));
            }
            let pending = store.borrow().pending_inputs.take();
            for action in pending {
                if let super::events::InputWrite::Start(root, _) = &action
                    && matches!(
                        resources.agents.stage(&root.task.owner_id),
                        Stage::Forking | Stage::Starting
                    )
                {
                    store.borrow().pending_inputs.borrow_mut().push(action);
                    continue;
                }
                let mut job = Box::pin(resources.agents.handle_input(action));
                if futures_util::poll!(&mut job).is_pending() {
                    inputs.push(job);
                }
            }
            for start in store.borrow_mut().pending_starts() {
                let stop = &stop;
                starting.push(async move { start.start(self, resources, stop).await });
            }
            let owners: Vec<_> = store.borrow().queues.borrow().keys().cloned().collect();
            for id in owners {
                let stage = resources.agents.stage(&id);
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
                    let durable_start = task.status() == agent::Status::Submitted
                        && task.database_registration.get()
                        && resources.agents.system_database.is_some();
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
                    let stop = &stop;
                    running.push(async move {
                        if durable_start {
                            let started = resources.agents.persist_start(&task).await;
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
                                task.fail(agent::Status::Failed, error);
                                store.borrow().cancel_children(task);
                                return;
                            }
                        }
                        if task.finishing.get() {
                            return;
                        }
                        let phase = task.phase_id.get();
                        let result = scope
                            .run(self.run_turn(resources, stop, &task, first))
                            .await;
                        if matches!(result, Err(Stop::Deadline)) && task.outcome().is_none() {
                            store.borrow().fail_limit(&limiter, "TIME_LIMIT");
                        }
                        let mut reply = match result {
                            Ok(Ok(Some(Turn::Reply(value)))) => Some(Ok(value)),
                            Ok(Ok(Some(Turn::Park))) => {
                                if let Err(error) = resources.agents.park(&task).await
                                    && task.fail(agent::Status::Failed, error)
                                {
                                    store.borrow().cancel_children(task.clone());
                                }
                                None
                            }
                            Ok(Ok(Some(Turn::Wait(command)))) => {
                                if let Err(error) =
                                    resources.agents.change_phase(&task, *command).await
                                {
                                    if task.fail(agent::Status::Failed, error) {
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
                            resources.agents.finish_turn(&task, phase, reply).await;
                        }
                        if let Some(mut after) = task.take_run_observers() {
                            // Keep afterRun behind the queued onCancel notification.
                            if task.status() == agent::Status::Canceled {
                                after.enqueue_remaining();
                                return;
                            }
                            // The task scope is closed. Observers have their own execution timeout.
                            let _ = ExecutionContext::root(scope.access.clone())
                                .run(self.dispatch_observers(after, resources, stop))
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
                    let mut work = Box::pin(async move { resources.agents.expire_wait(&task, phase).await });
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
        resources: &Resources,
        stop: &watch::Receiver<bool>,
        task: &Rc<RegisteredTask>,
        first: bool,
    ) -> Result<Option<Turn>, SporeError> {
        let registry = &resources.agents;
        let store = &registry.store;
        let agent = registry.live(task.executor_id())?;
        registry.check_run(task, &agent)?;
        // Waiting tasks need their dialogue only when execution resumes.
        if task.database_registration.get()
            && task.executor_id() == task.task.owner_id
            && (first || task.prompt.borrow().history_until.is_some())
        {
            let history = registry.dialogue(task).await?;
            registry.check_run(task, &agent)?;
            let mut prompt = task.prompt.borrow_mut();
            prompt.history = history;
            prompt.history_until = None;
        }
        if first {
            if task.executor_id() != task.task.owner_id {
                let owner = registry.live(&task.task.owner_id)?;
                if let Some(mut after) = self
                    .before_agent_call(
                        resources,
                        stop,
                        &owner,
                        task,
                        &task.task.id,
                        Operation::Delegate,
                    )
                    .await?
                {
                    after.started = true;
                    after.outcome(Ok((&json!({"executorId":task.executor_id()}), "success")));
                    self.dispatch_observers(after, resources, stop).await;
                }
            }
            self.before_agent_call(resources, stop, &agent, task, &task.task.id, Operation::Run)
                .await?;
        }
        let input_after = task.input_after.take();
        if let Some(after) = input_after {
            task.guard_hooks()?;
            self.dispatch_observers(after, resources, stop).await;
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
                self.before_agent_call(resources, stop, &agent, task, &request_id, Operation::Step)
                    .await?
            };
            registry.check_run(task, &agent)?;
            if let Some(observer) = &mut after {
                observer.started = true;
            }
            let remote = registry.remotes.get(task.executor_id());
            let result = if let Some(remote) = remote {
                remote.send(registry, &step).await
            } else {
                self.run_step(resources, stop, &agent, &mut step, &request_id)
                    .await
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
                    self.dispatch_observers(observer, resources, stop).await;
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
        resources: &Resources,
        stop: &watch::Receiver<bool>,
        agent: &Agent,
        step: &mut Step,
        request_id: &str,
    ) -> Result<Option<Turn>, SporeError> {
        let registry = &resources.agents;
        let store = &registry.store;
        // A restored approval can lead straight to a tool call, without another model request.
        step.prepare_tools(resources, &agent.tools).await?;
        let pending = step.active()?.prompt.borrow_mut().pending.take();
        let mut calls = if let Some(pending) = pending {
            pending
        } else {
            match self
                .generate_action(resources, stop, agent, step, request_id)
                .await?
            {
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
            registry.check_run(task, agent)?;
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
                (Calls::next_id(), Default::default(), true)
            };
            let mut data = json!({"requestId":request_id,"callId":call_id,"toolCallId":call.id,"name":call.name,"attempt":1});
            let sensitive = Annotations::for_tool(&registry.tools, &call.name).sensitive;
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
                    .tool_hooks(registry.tools.get(&call.name), Some(task), false)
                    .any(|h| h.point == crate::executor::hooks::Point::BeforeTool)
                {
                    task.guard_hooks()?;
                }
            }
            let mut tools = self.tool_calls(agent.tools.clone(), resources, stop);
            if allow
                && (matches!(
                    call.name.as_str(),
                    crate::tools::ARTIFACT_READ | crate::tools::ARTIFACT_LIST
                ) || crate::tools::memory::READ.contains(&call.name.as_str()))
            {
                tools.result_limit =
                    Some(step.tool_result_limit(registry, &call.id, &calls.as_slice()[1..])?);
            }
            let result = if allow {
                tools
                    .call_with_id(
                        &call.name,
                        &args,
                        Some(&task.task.id),
                        call_id.clone(),
                        &mut hooks,
                        async || {
                            store.borrow().start_tool(task, &data)?;
                            if let Err(error) = registry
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
                            registry.check_run(task, agent)
                        },
                    )
                    .await
            } else {
                Err(SporeError::new(
                    "ToolError",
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
            let after = hooks.finish(&result);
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
            if content.len() > agent::limits::MIN_TOOL_RESULT_BYTES as usize {
                let limit = match tools.result_limit {
                    Some(bytes) => bytes,
                    None => step.tool_result_limit(registry, &call.id, calls.as_slice())?,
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
                        registry
                            .save_tool_result(task, &call_id, content, !value.is_string(), limit)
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
                registry
                    .persist_call(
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
                self.dispatch_observers(hook, resources, stop).await;
                step.active()?;
            }
        }
        Ok(None)
    }
}
