use super::{
    CallResult, ExecutionContext, Instances, Interception, Output, REQUEST_INPUT, RegisteredTask,
    Registry, Resources, Result, Selection, SporeError, Target, ToolError, bindings, builtin,
    instances, memory, next_id,
};
use crate::{
    executor::{
        Executor,
        hooks::{Point, Proposal, Queue},
    },
    instance::InstanceId,
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use tokio::{sync::watch, time::Instant};

#[derive(Clone)]
pub(super) enum Route {
    Registry(Instances),
    Bound {
        endpoint: Option<instances::Endpoint>,
        deadline: Instant,
    },
}

#[derive(Clone)]
pub struct Calls {
    pub result_limit: Option<usize>,
    pub registry: Arc<Registry>,
    pub allowed: Selection,
    root: PathBuf,
    channels: bindings::Registry,
    pub(super) resources: Resources,
    stop: watch::Receiver<bool>,
    notifications: Queue,
    pub(super) route: Route,
}

impl crate::Runtime {
    pub(crate) fn tool_calls(
        &self,
        allowed: Selection,
        resources: &Resources,
        stop: &watch::Receiver<bool>,
    ) -> Calls {
        Calls {
            result_limit: None,
            registry: self.config.tools.clone(),
            allowed,
            root: self.config.module_dir.clone(),
            channels: self.published_channels.clone(),
            resources: resources.clone(),
            stop: stop.clone(),
            notifications: self.call_notifications.clone(),
            route: Route::Registry(self.tool_instances.clone()),
        }
    }
}

impl Calls {
    pub async fn definition(&self, id: &str) -> Result<&Value, SporeError> {
        self.registry[id].definition(id, &self.resources).await
    }

    pub async fn call(
        self,
        id: &str,
        args: Value,
        task_id: Option<&str>,
    ) -> Result<Output, SporeError> {
        let mut hooks = Interception::default();
        let result = self
            .call_with_id(id, &args, task_id, next_id(), &mut hooks, async || Ok(()))
            .await
            .and_then(|result| match result {
                CallResult::Ready(output) => Ok(output),
                _ => Err(SporeError::new(
                    "ToolError",
                    "TOOL_ACCESS_DENIED",
                    "tool",
                    "No approval channel",
                )),
            });
        if let Some(hook) = hooks.finish(result.as_ref().map_err(|e| e.code.as_ref())) {
            crate::executor::hooks::dispatch(
                hook,
                &self.root,
                &self.channels,
                &self.resources,
                &self.stop,
            )
            .await;
        }
        result.map_err(|mut error| {
            if error.code == "TOOL_INVALID_RESULT" && task_id.is_none() {
                error.code = "TOOL_EXECUTION_FAILED".into();
                error.message = format!("tool '{id}': {}", error.code);
            }
            error
        })
    }

    // Arm observers before waiting for capacity, but poll checks only after admission.
    fn prepare_hooks<'a>(
        &'a self,
        id: &'a str,
        args: &Value,
        task: Option<&'a RegisteredTask>,
        call_id: &str,
        scope: &'a ExecutionContext,
        hooks: &'a mut Interception,
    ) -> impl Future<Output = Result<Option<String>>> + use<'a> {
        let tool = self.registry.get(id);
        let handlers = self.allowed.tool_hooks(tool, task, false);
        let agent_requires = matches!(&self.allowed, Selection::Agent {approval_tools,..} if approval_tools.contains(id));
        let approval = task.and_then(|t| {
            t.approvals
                .borrow()
                .last()
                .filter(|a| a.event.data["callId"] == call_id)
                .cloned()
        });
        let approved = approval.as_ref().is_some_and(|item| item.consume(id, args));
        let required = agent_requires
            || task.is_some_and(|t| t.task.request.require_approval)
            || tool.is_some_and(|t| t.require_approval);
        let event = (approval.is_none()
            && handlers
                .clone()
                .any(|h| matches!(h.point, Point::BeforeTool | Point::AfterTool)))
        .then(|| {
            let (event, after) = self.allowed.tool_event(
                tool,
                id,
                args,
                task,
                call_id,
                &scope.access,
                &self.notifications,
            );
            hooks.after = after;
            event
        });
        async move {
            let authorized = || {
                self.allowed.callable(&scope.access, id)
                    && task.is_none_or(|t| t.allows_tool(&scope.access, id))
            };
            if !authorized() {
                return Err(crate::Error::ToolAccess);
            }
            if approval.is_some() {
                if !approved {
                    return Err(crate::Error::Approval);
                }
                return Ok(None);
            }
            let mut reasons = Vec::new();
            if let Some(event) = event {
                for hook in handlers.filter(|h| h.point == Point::BeforeTool) {
                    let mut resources = self.resources.clone();
                    resources.execution = scope.clone();
                    let proposal = crate::executor::hooks::run(
                        hook,
                        &self.root,
                        &self.channels,
                        resources,
                        self.stop.clone(),
                        Some(&event),
                    )
                    .await?;
                    if !authorized() {
                        return Err(crate::Error::ToolAccess);
                    }
                    if let Some(proposal) = proposal {
                        match proposal {
                            Proposal::Approval(reason) => reasons.push(reason),
                            Proposal::Response(value) => {
                                if !(id != REQUEST_INPUT || value.is_string()) {
                                    return Err(crate::Error::InputType);
                                }
                                if let Some(previous) = &hooks.response {
                                    if previous != &value {
                                        return Err(crate::Error::Responses);
                                    }
                                } else {
                                    hooks.response = Some(value);
                                }
                            }
                        }
                    }
                }
            }
            if !reasons.is_empty() {
                Ok(Some(reasons.join("\n")))
            } else if required {
                Ok(Some("Confirmation required".into()))
            } else {
                Ok(None)
            }
        }
    }

    pub async fn call_with_id(
        &self,
        id: &str,
        args: &Value,
        task_id: Option<&str>,
        call_id: String,
        hooks: &mut Interception,
        on_start: impl AsyncFnOnce() -> Result<(), SporeError>,
    ) -> Result<CallResult, SporeError> {
        let failure = |code: std::borrow::Cow<'static, str>| {
            let message = format!("tool '{id}': {code}");
            let mut error = SporeError::new("ToolError", code, "tool", message);
            error.details = json!({"toolId":id,"callId":call_id});
            error
        };
        let transport = |error: ToolError| failure(error.to_string().into());
        let fail = |code: &'static str| failure(code.into());
        let mut parent = ExecutionContext::current();
        parent.access = self.allowed.access(&parent.access);
        if !self.allowed.contains(id) || !self.allowed.callable(&parent.access, id) {
            return Err(fail("TOOL_ACCESS_DENIED"));
        }
        // The grant may change while waiting for capacity, hooks or an endpoint.
        let on_start = async || {
            if !self.allowed.callable(&parent.access, id) {
                return Err(fail("TOOL_ACCESS_DENIED"));
            }
            on_start().await?;
            if !self.allowed.callable(&parent.access, id) {
                return Err(fail("TOOL_ACCESS_DENIED"));
            }
            Ok(())
        };
        let store = self.resources.agents.store.clone();
        let task = if let Some(task_id) = task_id {
            let denied = || fail("TOOL_ACCESS_DENIED");
            let Selection::Agent { executor, .. } = &self.allowed else {
                return Err(denied());
            };
            let id_agent = executor.subject.strip_prefix("agent:").ok_or_else(denied)?;
            let Some(record) = self
                .resources
                .agents
                .task_for_executor(id_agent, parent.access.initiator(), task_id)
                .await?
            else {
                return Err(denied());
            };
            if !record.allows_tool(&parent.access, id) {
                return Err(denied());
            }
            Some(record)
        } else {
            None
        };
        let responded = |value| {
            CallResult::Ready(Output {
                call_id: call_id.clone(),
                value,
                outcome: "responded",
            })
        };
        if builtin(id).is_some() {
            let Some(task) = task else {
                return Err(fail("TOOL_ACCESS_DENIED"));
            };
            if memory::ALL.contains(&id) && !memory::valid(id, args) {
                return Err(fail("TOOL_INVALID_ARGUMENTS"));
            }
            if memory::WRITE.contains(&id) {
                let resource = args["memory"].as_str().unwrap();
                let view = self
                    .resources
                    .agents
                    .readable_memory(&task, resource)
                    .await?;
                if !view.is_some_and(|v| memory::permits(&v, resource, id)) {
                    return Err(fail("TOOL_ACCESS_DENIED"));
                }
            }
            let reason = self
                .prepare_hooks(id, args, Some(&task), &call_id, &parent, hooks)
                .await
                .map_err(|_| fail("TOOL_ACCESS_DENIED"))?;
            if let Some(reason) = reason {
                return Ok(CallResult::Approval(reason));
            }
            if let Some(value) = hooks.response.take() {
                return Ok(responded(value));
            }
            if id == REQUEST_INPUT {
                return Ok(CallResult::Input);
            }
            if task.outcome().is_some() {
                return Err(fail("TOOL_CANCELLED"));
            }
            on_start().await?;
            if let Some(after) = &mut hooks.after {
                after.started = true;
            }
            let value = if memory::ALL.contains(&id) {
                self.memory_tool(id, &task, args, &parent.access)
                    .await
                    .map_err(|error| match error.code.as_ref() {
                        "DATABASE_OUTCOME_UNKNOWN" => fail("UNKNOWN_TOOL_RESULT"),
                        "ACCESS_DENIED" => fail("TOOL_ACCESS_DENIED"),
                        _ => error,
                    })
            } else {
                self.resources
                    .agents
                    .artifact_tool(id, &task, args, &call_id, self.result_limit)
                    .await
                    .map_err(SporeError::from)
            }
            .map_err(|e| failure(e.code))?;
            return Ok(CallResult::Ready(Output {
                call_id,
                value,
                outcome: "success",
            }));
        }
        let tool = self
            .registry
            .get(id)
            .ok_or_else(|| fail("TOOL_ACCESS_DENIED"))?;
        let deadline = match &self.route {
            Route::Registry(_) => Instant::now() + tool.timeout,
            Route::Bound { deadline, .. } => *deadline,
        };
        let scope = parent.child(Some(deadline));
        let stopped = |reason| {
            fail(match reason {
                crate::execution::Stop::Deadline => "TOOL_TIMEOUT",
                crate::execution::Stop::Cancelled => "TOOL_CANCELLED",
            })
        };
        if !args.is_object() {
            return Err(fail("TOOL_INVALID_ARGUMENTS"));
        }
        let contract = match tool.contract.get() {
            Some(contract) => contract,
            None => scope
                .run(tool.load(id, &self.resources))
                .await
                .map_err(stopped)?
                .map_err(transport)?,
        };
        if !contract.input.validator.is_valid(args) {
            return Err(fail("TOOL_INVALID_ARGUMENTS"));
        }
        // Bind before waiting for a slot. A restarted instance must never receive this call.
        let endpoint = match &tool.target {
            Target::Instance(group) => match &self.route {
                Route::Registry(instances) => instances.get(group),
                Route::Bound { endpoint, .. } => endpoint.clone(),
            },
            _ => None,
        };
        let checks = self.prepare_hooks(id, args, task.as_deref(), &call_id, &scope, hooks);
        let _slot = scope
            .run(tool.slots.acquire())
            .await
            .map_err(stopped)?
            .expect("tool semaphore never closes");
        if let Some(reason) = checks.await.map_err(|_| fail("TOOL_ACCESS_DENIED"))? {
            if task.is_some() {
                return Ok(CallResult::Approval(reason));
            }
            return Err(fail("TOOL_ACCESS_DENIED"));
        }
        if task.as_ref().is_some_and(|t| t.outcome().is_some()) {
            return Err(fail("TOOL_CANCELLED"));
        }
        if let Some(value) = hooks.response.take() {
            return Ok(responded(value));
        }
        if let Target::Mcp(remote) = &tool.target {
            let headers = contract.mirrors.headers(args).map_err(transport)?;
            let ready = scope
                .run(remote.reserve(&self.resources))
                .await
                .map_err(stopped)?
                .map_err(transport)?;
            on_start().await?;
            if let Some(after) = &mut hooks.after {
                after.started = true;
            }
            let value = scope
                .run(Box::pin(ready.call(
                    &tool.handler,
                    args,
                    headers,
                    contract.output.as_ref(),
                )))
                .await
                .map_err(stopped)?
                .map_err(transport)?;
            return Ok(CallResult::Ready(Output {
                call_id,
                value,
                outcome: "success",
            }));
        }
        let call = std::rc::Rc::new(bindings::tool::Call {
            id: call_id.clone(),
            task,
            store,
            scope: scope.clone(),
        });
        let Target::Module(module, js) = &tool.target else {
            let endpoint = endpoint.ok_or_else(|| fail("TOOL_UNAVAILABLE"))?;
            let result = scope
                .run(async {
                    let ready = endpoint.reserve(&tool.handler).await.map_err(transport)?;
                    on_start().await?;
                    if let Some(after) = &mut hooks.after {
                        after.started = true;
                    }
                    ready
                        .invoke(args, &tool.context, &call)
                        .await
                        .map_err(transport)
                })
                .await;
            let value = match result {
                Err(crate::execution::Stop::Deadline) => return Err(fail("TOOL_TIMEOUT")),
                Err(crate::execution::Stop::Cancelled) => return Err(fail("TOOL_CANCELLED")),
                Ok(_) if Instant::now() >= deadline => return Err(fail("TOOL_TIMEOUT")),
                Ok(value) => value?,
            };
            return Ok(CallResult::Ready(Output {
                call_id,
                value,
                outcome: "success",
            }));
        };
        // Let the executor observe its deadline and finish resource cleanup.
        let mut resources = self.resources.clone();
        resources.execution = scope;
        let executor = Executor::for_module(
            &self.root,
            module,
            js,
            &Default::default(),
            self.stop.clone(),
            bindings::ChannelAccess {
                id: InstanceId::next(),
                channels: self.channels.clone(),
            },
            resources,
        )
        .await
        .map_err(|_| fail("TOOL_EXECUTION_FAILED"))?;
        // Module evaluation can already have side effects.
        on_start().await?;
        let result = executor
            .call_json(&tool.handler, args, |ctx| {
                let context = bindings::tool::context(&tool.context, &call, ctx)?;
                if let Some(after) = &mut hooks.after {
                    after.started = true;
                }
                Ok(context)
            })
            .await;
        if Instant::now() >= deadline {
            return Err(fail("TOOL_TIMEOUT"));
        }
        match result {
            Ok(Some(value)) => Ok(CallResult::Ready(Output {
                call_id,
                value,
                outcome: "success",
            })),
            Err(e) => Err(fail(match e.spore().map(|e| e.code.as_ref()) {
                Some("JS_EXECUTION_TIMEOUT") => "TOOL_TIMEOUT",
                Some("TOOL_INVALID_RESULT") => "TOOL_INVALID_RESULT",
                _ => "TOOL_EXECUTION_FAILED",
            })),
            _ => Err(fail("TOOL_CANCELLED")),
        }
    }
}
