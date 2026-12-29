mod errors;

use super::{access, task::worker};
use crate::agents::Registry;
use crate::agents::{
    builder::Overrides,
    requests::{Client, Command, Reply},
};
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsResult, JsValue, NativeFunction,
    class::{Class, ClassBuilder},
    js_string,
    object::{
        FunctionObjectBuilder, IntegrityLevel, ObjectInitializer,
        builtins::{JsArray, JsPromise},
    },
    property::Attribute,
};
use boa_gc::{Finalize, Trace};

#[derive(Trace, Finalize, JsData)]
pub(super) struct Agent(String);

fn lookup(id: &str, ctx: &mut Context) -> JsResult<Option<JsValue>> {
    let registry = ctx.get_data::<Registry>().expect("registered agents");
    let policy = access::policy(ctx);
    let Some(entry) = registry
        .agents
        .get(id)
        .filter(|_| policy.enforce("agent", id, "view"))
    else {
        return Ok(None);
    };
    wrap(id, entry.clone(), None, ctx).map(Some)
}

fn registry(ctx: &Context) -> Registry {
    ctx.get_data::<Registry>()
        .expect("registered agents")
        .clone()
}

pub(super) fn active(
    id: &str,
    action: &'static str,
    ctx: &mut Context,
) -> JsResult<std::sync::Arc<crate::agents::Agent>> {
    let registry = registry(ctx);
    if ctx.get_data::<Client>().is_some() && !registry.agents.contains_key(id) {
        let Reply::Agent(entry) = worker::request(ctx, id, Command::Inspect(action))? else {
            unreachable!()
        };
        return Ok(entry);
    }
    registry
        .authorized(access::policy(ctx), id, action)
        .map_err(|e| crate::errors::SporeError::from(e).into_js(ctx))
}

pub(super) fn id(value: &JsValue) -> JsResult<String> {
    value
        .as_object()
        .and_then(|o| o.downcast_ref::<Agent>().map(|a| a.0.clone()))
        .ok_or_else(|| JsNativeError::typ().with_message("expected Agent").into())
}

fn wrap(
    id: &str,
    entry: std::sync::Arc<crate::agents::Agent>,
    parent: Option<&JsValue>,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let registry = registry(ctx);
    let policy = access::policy(ctx);
    let ids = entry
        .tools
        .definitions(policy, &registry.tools)
        .into_iter()
        .map(|(id, _)| JsValue::from(js_string!(id)))
        .collect::<Vec<_>>();
    let description = entry
        .description
        .as_deref()
        .map(|s| JsValue::from(js_string!(s)))
        .unwrap_or_default();
    let tools = JsArray::from_iter(ids, ctx);
    tools.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    let object = Agent::from_data(Agent(id.into()), ctx)?;
    object.create_data_property_or_throw(js_string!("id"), js_string!(id), ctx)?;
    object.create_data_property_or_throw(js_string!("description"), description, ctx)?;
    if !entry.remote {
        object.create_data_property_or_throw(
            js_string!("model"),
            js_string!(entry.model.as_str()),
            ctx,
        )?;
        object.create_data_property_or_throw(
            js_string!("instruction"),
            js_string!(entry.instruction.as_str()),
            ctx,
        )?;
    }
    object.create_data_property_or_throw(js_string!("tools"), tools, ctx)?;
    if let Some(parent) = parent {
        object.create_data_property_or_throw(js_string!("parent"), parent.clone(), ctx)?;
    }
    let children = ObjectInitializer::with_native_data(Children(object.clone().into()), ctx)
        .function(
            NativeFunction::from_fn_ptr(children_get),
            js_string!("get"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(children_find),
            js_string!("find"),
            0,
        )
        .build();
    children.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    object.create_data_property_or_throw(js_string!("children"), children, ctx)?;
    super::task::install(&object, id, ctx)?;
    object.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(object.into())
}

fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = args
        .get_or_undefined(0)
        .as_string()
        .and_then(|s| s.to_std_string().ok())
        .ok_or_else(|| JsNativeError::typ().with_message("expected an agent ID string"))?;
    lookup(&id, ctx)?.ok_or_else(|| {
        JsNativeError::reference()
            .with_message(format!("unknown agent '{id}'"))
            .into()
    })
}

fn find(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if !this.as_object().is_some_and(|o| o.is::<Agent>()) {
        return Err(JsNativeError::typ().with_message("expected Agent").into());
    }
    let registry = ctx
        .get_data::<Registry>()
        .expect("registered agents")
        .clone();
    filtered(args, registry.agents.keys(), |id, ctx| lookup(id, ctx), ctx)
}

pub(super) fn filtered<T>(
    args: &[JsValue],
    items: impl IntoIterator<Item = T>,
    mut wrap: impl FnMut(T, &mut Context) -> JsResult<Option<JsValue>>,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let filter = match args.get_or_undefined(0) {
        v if v.is_undefined() => None,
        v => {
            let f = v.to_object(ctx)?.get(js_string!("filter"), ctx)?;
            if f.is_undefined() {
                None
            } else {
                Some(f.as_callable().ok_or_else(|| {
                    JsNativeError::typ().with_message("expected a filter function")
                })?)
            }
        }
    };
    let mut entries = Vec::new();
    let mut batch = crate::executor::fiber::Batch::default();
    for item in items {
        batch.step(ctx)?;
        let Some(entry) = wrap(item, ctx)? else {
            continue;
        };
        if let Some(filter) = &filter {
            let include = filter.call(&JsValue::undefined(), std::slice::from_ref(&entry), ctx)?;
            if !include.as_boolean().ok_or_else(|| {
                JsNativeError::typ().with_message("expected a boolean filter result")
            })? {
                continue;
            }
        }
        entries.push(entry);
    }
    Ok(JsArray::from_iter(entries, ctx).into())
}

fn dispose(owner: &str, ctx: &mut Context) -> JsResult<()> {
    if ctx.get_data::<Client>().is_some() {
        worker::request(ctx, owner, Command::Dispose)?;
        return Ok(());
    }
    registry(ctx)
        .dispose_as(access::policy(ctx), owner)
        .map_err(|e| crate::errors::SporeError::from(e).into_js(ctx))
}

fn control(name: &str, this: &JsValue, ctx: &mut Context) -> JsResult<JsPromise> {
    let owner = id(this)?;
    if ctx.get_data::<Client>().is_some() {
        let command = if name == "drain" {
            Command::Drain
        } else {
            Command::PauseAgent(name == "pause")
        };
        return Ok(worker::promise(ctx, owner, command));
    }
    active(&owner, "manage", ctx)?;
    let registry = registry(ctx);
    // Close admission before returning the promise, even if the caller awaits it later.
    let tasks = if name == "drain" {
        registry.store.borrow().drain_agent(&owner)
    } else {
        registry.store.borrow().pause_agent(&owner, name == "pause");
        Vec::new()
    };
    Ok(JsPromise::from_async_fn(
        async move |_| {
            for task in tasks {
                task.wait_terminal().await;
            }
            Ok(JsValue::undefined())
        },
        ctx,
    ))
}

impl Class for Agent {
    const NAME: &'static str = "Agent";
    const ATTRIBUTES: Attribute = Attribute::empty();
    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let stats = FunctionObjectBuilder::new(
            class.context().realm(),
            NativeFunction::from_fn_ptr(|this, _, ctx| {
                let owner = id(this)?;
                if ctx.get_data::<Client>().is_some() {
                    let Reply::Field(Some(stats)) = worker::request(ctx, &owner, Command::Stats)?
                    else {
                        unreachable!()
                    };
                    return JsValue::from_json(&stats, ctx);
                }
                let agent = active(&owner, "view", ctx)?;
                let stats = registry(ctx)
                    .store
                    .borrow()
                    .stats(&owner, agent.limits.max_concurrent_tasks);
                JsValue::from_json(&stats, ctx)
            }),
        )
        .build();
        for name in ["pause", "resume", "drain"] {
            class.method(
                js_string!(name),
                0,
                NativeFunction::from_copy_closure(move |this, _, ctx| {
                    Ok(control(name, this, ctx)
                        .or_else(|e| JsPromise::reject(e, ctx))?
                        .into())
                }),
            );
        }
        class
            .accessor(
                js_string!("stats"),
                Some(stats),
                None,
                Attribute::ENUMERABLE,
            )
            .static_method(
                js_string!("builder"),
                0,
                NativeFunction::from_fn_ptr(builder),
            )
            .method(js_string!("fork"), 0, NativeFunction::from_fn_ptr(fork))
            .method(
                js_string!("dispose"),
                0,
                NativeFunction::from_async_fn(async |this, _, ctx| {
                    let mut ctx = ctx.borrow_mut();
                    let owner = id(this)?;
                    dispose(&owner, &mut ctx)?;
                    Ok(JsValue::undefined())
                }),
            )
            .static_method(js_string!("get"), 1, NativeFunction::from_fn_ptr(get))
            .method(
                js_string!("run"),
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let owner = id(this)?;
                    super::task::submit(&owner, args.get_or_undefined(0), ctx)
                }),
            )
            .method(js_string!("find"), 1, NativeFunction::from_fn_ptr(find));
        Ok(())
    }
    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ()
            .with_message("use Agent.get(id)")
            .into())
    }
}

#[derive(Trace, Finalize, JsData)]
struct Children(JsValue);

fn children(this: &JsValue, ctx: &mut Context) -> JsResult<(JsValue, Vec<String>)> {
    let parent = this
        .as_object()
        .and_then(|o| o.downcast_ref::<Children>().map(|c| c.0.clone()))
        .ok_or_else(|| JsNativeError::typ().with_message("expected agent children"))?;
    let owner = id(&parent)?;
    if ctx.get_data::<Client>().is_some() {
        let Reply::Children(ids) = worker::request(ctx, &owner, Command::Children)? else {
            unreachable!()
        };
        return Ok((parent, ids));
    }
    active(&owner, "view", ctx)?;
    Ok((
        parent,
        registry(ctx).children(&owner, access::policy(ctx).initiator()),
    ))
}

fn children_find(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (parent, ids) = children(this, ctx)?;
    filtered(
        args,
        ids,
        |id, ctx| {
            let Ok(entry) = active(&id, "view", ctx) else {
                return Ok(None);
            };
            wrap(&id, entry, Some(&parent), ctx).map(Some)
        },
        ctx,
    )
}

fn children_get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (parent, ids) = children(this, ctx)?;
    let id = args
        .get_or_undefined(0)
        .as_string()
        .and_then(|s| s.to_std_string().ok())
        .ok_or_else(|| JsNativeError::typ().with_message("expected child ID"))?;
    if !ids.contains(&id) {
        return Err(JsNativeError::reference()
            .with_message("unknown child")
            .into());
    }
    wrap(&id, active(&id, "view", ctx)?, Some(&parent), ctx)
}

fn temporary(
    source: Option<String>,
    parent: Option<&JsValue>,
    template: Option<String>,
    requested_id: Option<String>,
    recovery: Option<Recovery>,
    opts: Overrides,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    use crate::agents::builder::{BuildError, Draft, Recovery as Backend};
    if recovery.is_some() && requested_id.is_none() {
        return Err(JsNativeError::typ()
            .with_message("recovery requires setId()")
            .into());
    }
    let recovery = match &recovery {
        None => None,
        Some(Recovery::Volume(name)) => {
            let Some(volumes) = ctx.get_data::<crate::Volumes>() else {
                return Err(access::denied_error(ctx));
            };
            if !["list", "read", "write"]
                .iter()
                .all(|action| access::policy(ctx).enforce("volume", name, action))
            {
                return Err(access::denied_error(ctx));
            }
            let volume = volumes.get(name).cloned().ok_or_else(|| {
                JsNativeError::reference().with_message("unknown recovery volume")
            })?;
            Some(Backend::Volume(name.clone(), volume))
        }
        Some(Recovery::Database(name)) => {
            if ctx.get_data::<::agent::databases::Databases>().is_none() {
                return Err(access::denied_error(ctx));
            }
            Some(Backend::Database(name.clone()))
        }
    };
    let draft = Draft {
        allowed: ctx
            .get_data::<crate::tools::worker::Client>()
            .map(|c| c.allowed.clone()),
        source,
        attach: parent.is_some(),
        template,
        id: requested_id,
        recovery,
        opts,
    };
    let result = if ctx.get_data::<Client>().is_some() {
        let owner = draft.source.clone().unwrap_or_default();
        let Reply::Built(result) = worker::request(ctx, &owner, Command::Build(Box::new(draft)))?
        else {
            unreachable!()
        };
        result
    } else {
        registry(ctx).build_agent(access::policy(ctx), draft, None)
    };
    let (id, entry) = result.map_err(|error| match error {
        BuildError::Type(msg) => JsNativeError::typ().with_message(msg).into(),
        BuildError::Reference(msg) => JsNativeError::reference().with_message(msg).into(),
        BuildError::Agent(e) => crate::errors::SporeError::from(e).into_js(ctx),
    })?;
    let result = wrap(&id, entry, parent, ctx);
    if result.is_err() {
        let _ = dispose(&id, ctx);
    }
    result
}

fn fork(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let source = id(this)?;
    let value = args.get_or_undefined(0);
    let opts = if value.is_undefined() {
        Overrides::default()
    } else if value.as_object().is_some_and(|o| o.is::<Agent>()) {
        return temporary(
            Some(source),
            Some(this),
            Some(id(value)?),
            None,
            None,
            Overrides::default(),
            ctx,
        );
    } else {
        let data = super::tree(value, ctx)?;
        if !data
            .as_object()
            .is_some_and(|obj| obj.values().all(|v| !v.is_null()))
        {
            return Err(JsNativeError::typ()
                .with_message("expected agent overrides")
                .into());
        }
        serde_json::from_value(data)
            .map_err(|_| JsNativeError::typ().with_message("unsupported fork override"))?
    };
    temporary(Some(source), Some(this), None, None, None, opts, ctx)
}

#[derive(Clone, Trace, Finalize)]
enum Recovery {
    Volume(String),
    Database(String),
}

#[derive(Default, Trace, Finalize, JsData)]
struct Builder {
    source: Option<String>,
    id: Option<String>,
    recovery: Option<Recovery>,
    #[unsafe_ignore_trace]
    opts: Overrides,
}

fn builder(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let mut obj = ObjectInitializer::with_native_data(Builder::default(), ctx);
    for method in [
        "from",
        "setId",
        "setRecoveryVolume",
        "setRecoveryDatabase",
        "setModel",
        "setTools",
        "setInstruction",
        "build",
    ] {
        obj.function(
            NativeFunction::from_copy_closure(move |this, args, ctx| {
                let object = this
                    .as_object()
                    .ok_or_else(|| JsNativeError::typ().with_message("expected Agent builder"))?;
                let draft = || {
                    object
                        .downcast_mut::<Builder>()
                        .ok_or_else(|| JsNativeError::typ().with_message("expected Agent builder"))
                };
                let value = args.get_or_undefined(0);
                let string = || {
                    value
                        .as_string()
                        .and_then(|s| s.to_std_string().ok())
                        .ok_or_else(|| JsNativeError::typ().with_message("expected string"))
                };
                match method {
                    "from" => draft()?.source = Some(id(value)?),
                    "setId" => {
                        let name = string()?;
                        if name.trim().is_empty()
                            || name.contains('*')
                            || name.starts_with("temporary-")
                        {
                            return Err(JsNativeError::typ()
                                .with_message("invalid or reserved agent ID")
                                .into());
                        }
                        draft()?.id = Some(name);
                    }
                    "setRecoveryVolume" => draft()?.recovery = Some(Recovery::Volume(string()?)),
                    "setRecoveryDatabase" => {
                        draft()?.recovery = Some(Recovery::Database(string()?))
                    }
                    "setModel" => draft()?.opts.model = Some(string()?),
                    "setTools" => {
                        let names = serde_json::from_value(super::tree(value, ctx)?)
                            .map_err(|_| JsNativeError::typ().with_message("expected tool IDs"))?;
                        draft()?.opts.tools = Some(names);
                    }
                    "setInstruction" => draft()?.opts.instruction = Some(string()?),
                    _ => {
                        let draft = draft()?;
                        let source = draft.source.clone();
                        let opts = draft.opts.clone();
                        let name = draft.id.clone();
                        let recovery = draft.recovery.clone();
                        drop(draft);
                        return temporary(source, None, None, name, recovery, opts, ctx);
                    }
                }
                Ok(this.clone())
            }),
            js_string!(method),
            usize::from(method != "build"),
        );
    }
    Ok(obj.build().into())
}
