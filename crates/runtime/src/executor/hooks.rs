mod after;
use super::{Executor, exports::Exports};
use crate::Result;
use crate::{
    Runtime,
    bindings::{ChannelAccess, Resources},
    instance::{Instance, InstanceId},
    module::{JsOptions, Module},
};
pub(crate) use after::dispatch;
pub(crate) use agent::hooks::{Hook, Observers, Point, Proposal, Queue};
use boa_engine::{
    Context as JsContext, JsData, JsNativeError, JsObject, JsResult, JsValue, NativeFunction,
    js_string,
    object::{FunctionObjectBuilder, IntegrityLevel},
};
use boa_gc::{Finalize, Trace};
use futures_util::future::LocalBoxFuture;

use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeMap, sync::Arc, time::SystemTime};
use tokio::sync::{mpsc, watch};

#[derive(Trace, Finalize, JsData)]
struct NativeDecision(#[unsafe_ignore_trace] Decision);

#[derive(Clone)]
enum Decision {
    Allow,
    Deny(String),
    Propose(Proposal),
}

fn prepare_check(event: &JsValue, point: Point, ctx: &mut JsContext) -> JsResult<()> {
    let object = event.as_object().expect("hook snapshot");
    for key in object.own_property_keys(ctx)? {
        crate::bindings::freeze(&object.get(key, ctx)?, ctx)?;
    }
    for name in ["allow", "deny", "requestApproval", "respond"] {
        if matches!(name, "requestApproval" | "respond") && point != Point::BeforeTool {
            continue;
        }
        let method = NativeFunction::from_copy_closure(move |_, args, ctx| {
            let decision = if name == "allow" {
                Decision::Allow
            } else if name == "respond" {
                let value = args
                    .first()
                    .ok_or_else(|| JsNativeError::typ().with_message("expected a JSON result"))?;
                Decision::Propose(Proposal::Response(crate::bindings::tree(value, ctx)?))
            } else {
                let reason = args
                    .first()
                    .and_then(JsValue::as_string)
                    .and_then(|s| s.to_std_string().ok())
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| JsNativeError::typ().with_message("expected a reason"))?;
                if name == "deny" {
                    Decision::Deny(reason)
                } else {
                    Decision::Propose(Proposal::Approval(reason))
                }
            };
            Ok(JsObject::from_proto_and_data(None, NativeDecision(decision)).into())
        });
        let function = FunctionObjectBuilder::new(ctx.realm(), method).build();
        object.create_data_property_or_throw(js_string!(name), function, ctx)?;
    }
    object.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(())
}

pub type Handlers = BTreeMap<String, (Arc<Module>, JsOptions)>;

type Notification<'a> = LocalBoxFuture<'a, ()>;

pub(crate) fn queue<'a>() -> (
    mpsc::Sender<Notification<'a>>,
    impl Future<Output = ()> + 'a,
) {
    let (tx, mut rx) = mpsc::channel::<Notification<'a>>(64);
    (tx, async move {
        while let Some(notify) = rx.recv().await {
            notify.await;
        }
    })
}

pub(crate) async fn run(
    hook: &Hook,
    root: &std::path::Path,
    channels: &crate::bindings::Registry,
    mut resources: Resources,
    stop: watch::Receiver<bool>,
    event: Option<&Value>,
) -> Result<Option<Proposal>> {
    let (module, js) = resources
        .shared
        .handlers
        .get(&hook.binding)
        .ok_or(crate::Error::UnknownHook)?
        .clone();
    resources.execution =
        resources
            .execution
            .hook(hook.point.name(), &hook.module, &hook.handler)?;
    let executor = Executor::for_module(
        root,
        &module,
        &js,
        &Default::default(),
        stop,
        ChannelAccess {
            id: InstanceId::next(),
            channels: channels.clone(),
        },
        resources,
    )
    .await?;
    let point = hook.point;
    let agent_event = event.is_some_and(|e| e.get("agent").is_some());
    let handler = hook.handler.clone();
    let decision = executor
        .env
        .execute_handler(
            None,
            |ctx| {
                event
                    .map(|value| JsValue::from_json(value, ctx))
                    .transpose()
            },
            async move |ex, arg| {
                if point.before()
                    && let Some(arg) = &arg
                {
                    prepare_check(arg, point, &mut ex.ctx)?;
                } else if (point != Point::AfterReady || agent_event)
                    && let Some(arg) = &arg
                {
                    crate::bindings::freeze(arg, &mut ex.ctx)?;
                }
                let ctx = RefCell::new(&mut ex.ctx);
                let mut exports = Exports::load(&executor.module, &ex.jobs, &ctx).await?;
                let Some(arg) = arg else {
                    exports.function(&handler)?;
                    return Ok(Decision::Allow);
                };
                let result = exports.call(&handler, &[arg]).await?;
                if !point.before() || result.is_undefined() {
                    return Ok(Decision::Allow);
                }
                result
                    .as_object()
                    .and_then(|o| o.downcast_ref::<NativeDecision>().map(|d| d.0.clone()))
                    .ok_or_else(|| {
                        JsNativeError::typ()
                            .with_message("invalid hook decision")
                            .into()
                    })
            },
        )
        .await?
        .ok_or(crate::Error::HookStopped)?;
    match decision {
        Decision::Allow => Ok(None),
        Decision::Propose(proposal) => Ok(Some(proposal)),
        Decision::Deny(reason) => {
            Err(crate::errors::SporeError::new("SporeError", "HOOK_DENIED", "hooks", reason).into())
        }
    }
}
impl Runtime {
    pub(crate) async fn hook(
        &self,
        hook: &Hook,
        resources: Resources,
        stop: watch::Receiver<bool>,
        event: Option<&Value>,
    ) -> Result<()> {
        run(
            hook,
            &self.config.module_dir,
            &self.published_channels,
            resources,
            stop,
            event,
        )
        .await
        .map(|_| ())
    }

    pub(crate) async fn validate_hooks(
        &self,
        resources: &Resources,
        stop: &watch::Receiver<bool>,
    ) -> Result<()> {
        for hook in self
            .config
            .tools
            .values()
            .flat_map(|t| t.tool_hooks.iter())
            .chain(
                self.config
                    .agents
                    .values()
                    .flat_map(|a| a.hooks.iter().chain(a.task_hooks.iter())),
            )
        {
            self.hook(hook, resources.clone(), stop.clone(), None)
                .await
                .map_err(|source| {
                    crate::Error::Hook(
                        { format!("{} {}.{}", hook.point.name(), hook.module, hook.handler) },
                        Box::new(source),
                    )
                })?;
        }
        for (group, hooks) in &self.config.instance_hooks {
            for (index, hook) in hooks.iter().enumerate() {
                if hooks[..index].iter().any(|previous| {
                    previous.module == hook.module
                        && previous.handler == hook.handler
                        && self.config.handlers[&previous.binding].1
                            == self.config.handlers[&hook.binding].1
                }) {
                    continue;
                }
                let mut resources = resources.clone();
                resources.execution = crate::execution::ExecutionContext::root(
                    self.config.access.instance(group, InstanceId::next()),
                );
                self.hook(hook, resources, stop.clone(), None)
                    .await
                    .map_err(|source| {
                        crate::Error::Hook(
                            {
                                format!(
                                    "group '{group}' {} {}.{}",
                                    hook.point.name(),
                                    hook.module,
                                    hook.handler
                                )
                            },
                            Box::new(source),
                        )
                    })?;
            }
        }
        Ok(())
    }

    pub(crate) async fn run_hooks<'a>(
        &'a self,
        point: Point,
        instance: &Instance,
        resources: &Resources,
        stop: &watch::Receiver<bool>,
        queue: &mpsc::Sender<Notification<'a>>,
    ) -> Result<()> {
        let Some(hooks) = self.config.instance_hooks.get(&instance.group_id) else {
            return Ok(());
        };
        let mut hooks = hooks.iter().filter(|h| h.point == point).peekable();
        if hooks.peek().is_none() {
            return Ok(());
        }
        let name = point.name();
        let subject = &resources.execution.access.subject;
        let metrics = self
            .config
            .metrics
            .instances
            .get(&instance.group_id)
            .and_then(|m| m.hooks.as_ref());
        let event = Arc::new(json!({
            "id": format!("{subject}:{name}"),
            "name": name, "phase": if point.before() { "before" } else { "after" },
            "timestamp": SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis(),
            "executionId": subject, "subject": subject,
            "metadata": {}, "instance": {"id": instance.id.0.to_string(), "groupId": instance.group_id}
        }));
        for hook in hooks {
            if *stop.borrow() {
                break;
            }
            let event = event.clone();
            let resources = resources.clone();
            let stop = stop.clone();
            let notify = async move {
                if *stop.borrow() {
                    return Ok(());
                }
                let start = metrics.map(|_| std::time::Instant::now());
                let result = self.hook(hook, resources, stop.clone(), Some(&event)).await;
                if let Some((metrics, start)) = metrics.zip(start) {
                    let outcome = match &result {
                        Ok(()) => "ok",
                        Err(_) if *stop.borrow() => "stopped",
                        Err(error) => match error.spore().map(|e| e.code.as_ref()) {
                            Some("JS_EXECUTION_TIMEOUT") => "timeout",
                            Some("HOOK_DENIED") => "denied",
                            _ => "error",
                        },
                    };
                    metrics
                        .duration
                        .with_label_values(&[name, outcome])
                        .observe(start.elapsed().as_secs_f64());
                }
                if let Err(error) = result
                    && !*stop.borrow()
                {
                    if point.before() {
                        return Err(error).map_err(|source| {
                            crate::Error::Hook(
                                format!("{name} {}.{}", hook.module, hook.handler),
                                Box::new(source),
                            )
                        });
                    }
                    tracing::warn!(handler = %hook.handler, id = %event["id"], %error, "hook failed");
                }
                Ok(())
            };
            if hook.background {
                if queue
                    .try_send(Box::pin(async move {
                        if let Err(error) = notify.await {
                            tracing::warn!(name, %error, "background hook failed");
                        }
                    }))
                    .is_err()
                {
                    if let Some(metrics) = metrics {
                        metrics.dropped.with_label_values(&[name]).inc();
                    }
                    tracing::warn!(handler = %hook.handler, name, "hook queue full, notification skipped");
                }
            } else {
                notify.await?;
            }
        }
        Ok(())
    }
}
