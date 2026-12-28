mod after;
use super::{Executor, exports::Exports};
use crate::{
    Runtime,
    bindings::{ChannelAccess, Resources},
    instance::{Instance, InstanceId},
    module::{Capability, JsLimits, JsOptions, Module},
};
pub(crate) use after::{Observers, Queue};
use anyhow::{Context, Result, ensure};
use boa_engine::{
    Context as JsContext, JsData, JsNativeError, JsObject, JsResult, JsValue, NativeFunction,
    js_string,
    object::{FunctionObjectBuilder, IntegrityLevel},
};
use boa_gc::{Finalize, Trace};
use futures_util::future::LocalBoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{mpsc, watch};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Point {
    BeforeStart,
    AfterReady,
    BeforeDelegate,
    AfterDelegate,
    BeforeFork,
    AfterFork,
    BeforeDispose,
    AfterDispose,
    BeforeTool,
    AfterTool,
    BeforeRun,
    AfterRun,
    OnPause,
    OnResume,
    OnCancel,
    BeforeStep,
    AfterStep,
    BeforeModel,
    AfterModel,
}

impl Point {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::BeforeStart => "beforeStart",
            Self::AfterReady => "afterReady",
            Self::BeforeDelegate => "beforeDelegate",
            Self::AfterDelegate => "afterDelegate",
            Self::BeforeFork => "beforeFork",
            Self::AfterFork => "afterFork",
            Self::BeforeDispose => "beforeDispose",
            Self::AfterDispose => "afterDispose",
            Self::BeforeTool => "beforeTool",
            Self::AfterTool => "afterTool",
            Self::BeforeRun => "beforeRun",
            Self::AfterRun => "afterRun",
            Self::OnPause => "onPause",
            Self::OnResume => "onResume",
            Self::OnCancel => "onCancel",
            Self::BeforeStep => "beforeStep",
            Self::AfterStep => "afterStep",
            Self::BeforeModel => "beforeModel",
            Self::AfterModel => "afterModel",
        }
    }

    pub(crate) fn agent_lifecycle(self) -> bool {
        matches!(
            self,
            Self::BeforeStart
                | Self::AfterReady
                | Self::BeforeDelegate
                | Self::BeforeFork
                | Self::AfterDelegate
                | Self::AfterFork
                | Self::BeforeDispose
                | Self::AfterDispose
        )
    }

    fn before(self) -> bool {
        matches!(
            self,
            Self::BeforeStart
                | Self::BeforeDelegate
                | Self::BeforeFork
                | Self::BeforeTool
                | Self::BeforeModel
                | Self::BeforeStep
                | Self::BeforeRun
        )
    }
}

#[derive(Clone)]
pub(crate) enum Proposal {
    Approval(String),
    Response(Value),
}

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

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InstanceHooks {
    #[serde(default)]
    before_start: Vec<Binding>,
    #[serde(default)]
    after_ready: Vec<Binding>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    module: String,
    handler: String,
    capabilities: Option<BTreeSet<Capability>>,
    #[serde(default)]
    limits: JsLimits,
    #[serde(default)]
    background: bool,
}

#[derive(Clone)]
pub(crate) struct Hook {
    pub(crate) point: Point,
    module: Arc<Module>,
    handler: String,
    js: JsOptions,
    pub(crate) background: bool,
}

impl InstanceHooks {
    pub fn resolve(self, modules: &BTreeMap<String, Arc<Module>>) -> Result<Vec<Hook>> {
        resolve(
            [
                (Point::BeforeStart, self.before_start),
                (Point::AfterReady, self.after_ready),
            ],
            modules,
        )
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ToolHooks {
    #[serde(default)]
    before_tool: Vec<Binding>,
    #[serde(default)]
    after_tool: Vec<Binding>,
}

impl ToolHooks {
    pub fn resolve(self, modules: &BTreeMap<String, Arc<Module>>) -> Result<Arc<[Hook]>> {
        Ok(resolve(
            [
                (Point::BeforeTool, self.before_tool),
                (Point::AfterTool, self.after_tool),
            ],
            modules,
        )?
        .into())
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct AgentHooks {
    before_start: Vec<Binding>,
    after_ready: Vec<Binding>,
    before_delegate: Vec<Binding>,
    after_delegate: Vec<Binding>,
    before_fork: Vec<Binding>,
    after_fork: Vec<Binding>,
    before_dispose: Vec<Binding>,
    after_dispose: Vec<Binding>,
    before_run: Vec<Binding>,
    after_run: Vec<Binding>,
    on_pause: Vec<Binding>,
    on_resume: Vec<Binding>,
    on_cancel: Vec<Binding>,
    before_step: Vec<Binding>,
    after_step: Vec<Binding>,
    before_model: Vec<Binding>,
    after_model: Vec<Binding>,
    before_tool: Vec<Binding>,
    after_tool: Vec<Binding>,
}

impl AgentHooks {
    pub fn resolve(self, modules: &BTreeMap<String, Arc<Module>>) -> Result<Arc<[Hook]>> {
        Ok(resolve(
            [
                (Point::BeforeStart, self.before_start),
                (Point::AfterReady, self.after_ready),
                (Point::BeforeDelegate, self.before_delegate),
                (Point::AfterDelegate, self.after_delegate),
                (Point::BeforeFork, self.before_fork),
                (Point::AfterFork, self.after_fork),
                (Point::BeforeDispose, self.before_dispose),
                (Point::AfterDispose, self.after_dispose),
                (Point::BeforeRun, self.before_run),
                (Point::AfterRun, self.after_run),
                (Point::OnPause, self.on_pause),
                (Point::OnResume, self.on_resume),
                (Point::OnCancel, self.on_cancel),
                (Point::BeforeStep, self.before_step),
                (Point::AfterStep, self.after_step),
                (Point::BeforeModel, self.before_model),
                (Point::AfterModel, self.after_model),
                (Point::BeforeTool, self.before_tool),
                (Point::AfterTool, self.after_tool),
            ],
            modules,
        )?
        .into())
    }
}

pub(crate) fn now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn resolve(
    groups: impl IntoIterator<Item = (Point, Vec<Binding>)>,
    modules: &BTreeMap<String, Arc<Module>>,
) -> Result<Vec<Hook>> {
    groups
        .into_iter()
        .flat_map(|(point, bindings)| bindings.into_iter().map(move |binding| (point, binding)))
        .map(|(point, binding)| {
            ensure!(
                !point.before() || !binding.background,
                "{} cannot run in background",
                point.name()
            );
            let module = modules
                .get(&binding.module)
                .with_context(|| format!("unknown hook module '{}'", binding.module))?;
            ensure!(!binding.handler.trim().is_empty(), "empty hook handler");
            let mut js = module.js.handler(binding.capabilities, binding.limits)?;
            js.limits
                .execution_timeout
                .get_or_insert(Duration::from_secs(5));
            Ok(Hook {
                point,
                module: module.clone(),
                handler: binding.handler,
                js,
                background: binding.background,
            })
        })
        .collect()
}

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

impl Hook {
    pub(crate) fn recovery_id(&self) -> String {
        use sha2::{Digest, Sha256};
        let binding = json!([
            self.point.name(),
            self.module.name,
            self.handler,
            self.js,
            self.background
        ]);
        format!("{:x}", Sha256::digest(binding.to_string()))
    }

    pub(crate) fn key(&self) -> (Point, &str, &str) {
        (self.point, &self.module.name, &self.handler)
    }

    pub(crate) async fn run(
        &self,
        root: &std::path::Path,
        channels: &crate::bindings::Registry,
        mut resources: Resources,
        stop: watch::Receiver<bool>,
        event: Option<&Value>,
    ) -> Result<Option<Proposal>> {
        resources.execution =
            resources
                .execution
                .hook(self.point.name(), &self.module.name, &self.handler)?;
        let executor = Executor::for_module(
            root,
            &self.module,
            &self.js,
            &Default::default(),
            stop,
            ChannelAccess {
                id: InstanceId::next(),
                channels: channels.clone(),
            },
            resources,
        )
        .await?;
        let point = self.point;
        let agent_event = event.is_some_and(|e| e.get("agent").is_some());
        let handler = self.handler.clone();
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
            .context("hook execution stopped")?;
        match decision {
            Decision::Allow => Ok(None),
            Decision::Propose(proposal) => Ok(Some(proposal)),
            Decision::Deny(reason) => {
                Err(
                    crate::error::SporeError::new("SporeError", "HOOK_DENIED", "hooks", reason)
                        .into(),
                )
            }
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
        hook.run(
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
                .with_context(|| {
                    format!(
                        "{} {}.{}",
                        hook.point.name(),
                        hook.module.name,
                        hook.handler
                    )
                })?;
        }
        for (group, hooks) in &self.config.instance_hooks {
            for (index, hook) in hooks.iter().enumerate() {
                if hooks[..index].iter().any(|previous| {
                    previous.module.name == hook.module.name
                        && previous.handler == hook.handler
                        && previous.js == hook.js
                }) {
                    continue;
                }
                let mut resources = resources.clone();
                resources.execution = crate::execution::ExecutionContext::root(
                    self.config.access.instance(group, InstanceId::next()),
                );
                self.hook(hook, resources, stop.clone(), None)
                    .await
                    .with_context(|| {
                        format!(
                            "group '{group}' {} {}.{}",
                            hook.point.name(),
                            hook.module.name,
                            hook.handler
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
                        Err(error) => match error
                            .downcast_ref::<crate::error::SporeError>()
                            .map(|e| e.code.as_ref())
                        {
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
                        return Err(error).with_context(|| {
                            format!("{name} {}.{}", hook.module.name, hook.handler)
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
