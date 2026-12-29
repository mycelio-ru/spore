use super::*;
use crate::agents::artifacts::VersionData;
use crate::executor::hooks::Point;
use serde_json::{Value, json};
use std::sync::Arc;

use crate::agents::store::{Registration, Target};

#[derive(Trace, Finalize, JsData)]
struct Builder(#[unsafe_ignore_trace] Draft);

#[derive(Default)]
struct Draft {
    limits: agent::limits::Overrides,
    message: Option<Arc<inference::llm::Message>>,
    metadata: Option<Value>,
    priority: i32,
    detached: bool,
    require_approval: bool,
    tools: Option<Vec<String>>,
    hooks: Vec<(Point, Target)>,
    artifacts: Vec<Arc<VersionData>>,
    recipient: Option<String>,
    memory: Option<crate::memory::Attachment>,
}

#[derive(Trace, Finalize, JsData)]
struct ContextBuilder(#[unsafe_ignore_trace] Option<Concurrency>);

#[derive(Clone, Trace, Finalize, JsData)]
pub(super) enum Built {
    Context(#[unsafe_ignore_trace] Option<Concurrency>),
    Task(#[unsafe_ignore_trace] Registration),
}

fn frozen(request: Built, ctx: &mut Context) -> JsResult<JsValue> {
    let obj = ObjectInitializer::with_native_data(request, ctx).build();
    obj.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(obj.into())
}

pub(super) fn context(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let set = NativeFunction::from_fn_ptr(|this, args, ctx| {
        let mode = serde_json::from_value(super::super::tree(args.get_or_undefined(0), ctx)?)
            .map_err(|_| invalid("expected sequential, parallel or reject"))?;
        let obj = this
            .as_object()
            .ok_or_else(|| invalid("expected Context builder"))?;
        obj.downcast_mut::<ContextBuilder>()
            .ok_or_else(|| invalid("expected Context builder"))?
            .0 = Some(mode);
        Ok(this.clone())
    });
    let build = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let mode = this
            .as_object()
            .and_then(|o| o.downcast_ref::<ContextBuilder>().map(|b| b.0))
            .ok_or_else(|| invalid("expected Context builder"))?;
        frozen(Built::Context(mode), ctx)
    });
    Ok(
        ObjectInitializer::with_native_data(ContextBuilder(None), ctx)
            .function(set, js_string!("setConcurrency"), 1)
            .function(build, js_string!("build"), 0)
            .build()
            .into(),
    )
}

pub(super) fn task(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let build = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let obj = this
            .as_object()
            .ok_or_else(|| invalid("expected Task builder"))?;
        let builder = obj
            .downcast_ref::<Builder>()
            .ok_or_else(|| invalid("expected Task builder"))?;
        let draft = &builder.0;
        let request = agent::Request {
            message: draft
                .message
                .clone()
                .ok_or_else(|| invalid("task message required"))?,
            metadata: draft.metadata.clone().unwrap_or_else(|| json!({})),
            limits: draft.limits.clone(),
            priority: draft.priority,
            detached: draft.detached,
            require_approval: draft.require_approval,
            tools: draft.tools.clone(),
        };
        frozen(
            Built::Task(Registration {
                request: Arc::new(request),
                hooks: draft.hooks.clone().into(),
                inputs: draft.artifacts.clone().into(),
                recipient: draft.recipient.clone(),
                memory: draft.memory.clone(),
            }),
            ctx,
        )
    });
    let mut object = ObjectInitializer::with_native_data(Builder(Draft::default()), ctx);
    for (method, hook) in [
        ("setMessage", None),
        ("setMetadata", None),
        ("setPriority", None),
        ("setDetached", None),
        ("setTools", None),
        ("setArtifacts", None),
        ("setMemory", None),
        ("setApproval", None),
        ("setLimits", None),
        ("onBeforeRun", Some(Point::BeforeRun)),
        ("onAfterRun", Some(Point::AfterRun)),
        ("onPause", Some(Point::OnPause)),
        ("onResume", Some(Point::OnResume)),
        ("onCancel", Some(Point::OnCancel)),
        ("onBeforeStep", Some(Point::BeforeStep)),
        ("onAfterStep", Some(Point::AfterStep)),
        ("onBeforeModel", Some(Point::BeforeModel)),
        ("onAfterModel", Some(Point::AfterModel)),
        ("onBeforeTool", Some(Point::BeforeTool)),
        ("onAfterTool", Some(Point::AfterTool)),
    ] {
        let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
            let obj = this
                .as_object()
                .ok_or_else(|| invalid("expected Task builder"))?;
            let value = args.get_or_undefined(0);
            let builder = || {
                obj.downcast_mut::<Builder>()
                    .ok_or_else(|| invalid("expected Task builder"))
            };
            match method {
                "setMessage" => {
                    builder()?.0.message =
                        Some(Arc::new(super::super::model::user_message(value, ctx)?))
                }
                "setMemory" => {
                    let memory = crate::bindings::memory::attachment(args, ctx)?;
                    builder()?.0.memory = Some(memory);
                }
                "setArtifacts" => {
                    let inputs = artifact::inputs(value, ctx)?;
                    let recipient = match args.get(1) {
                        Some(value) if !value.is_undefined() => {
                            let id = super::super::agent::id(value)?;
                            if !super::super::agent::active(&id, "view", ctx)?.remote {
                                return Err(invalid("expected external A2A agent"));
                            }
                            Some(id)
                        }
                        _ => None,
                    };
                    let mut builder = builder()?;
                    builder.0.artifacts = inputs;
                    builder.0.recipient = recipient;
                }
                "setMetadata" => {
                    let metadata = super::super::tree(value, ctx)?;
                    if !metadata.is_object() {
                        return Err(invalid("expected metadata object"));
                    }
                    builder()?.0.metadata = Some(metadata);
                }
                "setPriority" => {
                    let n = value
                        .as_number()
                        .ok_or_else(|| invalid("expected integer priority"))?;
                    if n as i32 as f64 != n {
                        return Err(invalid("expected 32-bit integer priority"));
                    }
                    builder()?.0.priority = n as i32;
                }
                "setDetached" => {
                    builder()?.0.detached = value
                        .as_boolean()
                        .ok_or_else(|| invalid("expected boolean detached"))?
                }
                "setLimits" => {
                    let mut opts = super::super::tree(value, ctx)?;
                    for v in opts
                        .as_object_mut()
                        .ok_or_else(|| invalid("expected limits object"))?
                        .values_mut()
                    {
                        let n = v
                            .as_f64()
                            .filter(|n| *n as u32 as f64 == *n)
                            .ok_or_else(|| invalid("expected unsigned integer limit"))?;
                        *v = Value::from(n as u32);
                    }
                    builder()?.0.limits =
                        serde_json::from_value(opts).map_err(|_| invalid("unknown task limit"))?;
                }
                "setApproval" => {
                    match value
                        .as_string()
                        .and_then(|s| s.to_std_string().ok())
                        .as_deref()
                    {
                        Some("always") => builder()?.0.require_approval = true,
                        _ => return Err(invalid("expected always")),
                    }
                }
                "setTools" => {
                    let ids: Vec<String> = serde_json::from_value(super::super::tree(value, ctx)?)
                        .map_err(|_| invalid("expected tool IDs"))?;
                    let mut unique = std::collections::BTreeSet::new();
                    if ids
                        .iter()
                        .any(|id| inference::llm::function_name(id).is_err() || !unique.insert(id))
                    {
                        return Err(invalid("invalid or duplicate tool ID"));
                    }
                    builder()?.0.tools = Some(ids);
                }
                _ => {
                    let point = hook.expect("registered task hook");
                    let value = super::super::tree(value, ctx)?;
                    if !value.is_object() {
                        return Err(invalid("expected {module, handler}"));
                    }
                    let target: Target = serde_json::from_value(value)
                        .map_err(|_| invalid("expected {module, handler}"))?;
                    if target.module.trim().is_empty() || target.handler.trim().is_empty() {
                        return Err(invalid("empty hook module or handler"));
                    }
                    let entry = (point, target);
                    let mut builder = builder()?;
                    if builder.0.hooks.contains(&entry) {
                        return Err(invalid("duplicate task hook"));
                    }
                    builder.0.hooks.push(entry);
                }
            }
            Ok(this.clone())
        });
        object.function(set, js_string!(method), 1);
    }
    Ok(object
        .function(build, js_string!("build"), 0)
        .build()
        .into())
}
