pub(super) mod worker;
use crate::agents::requests::{Client, Request};
mod approval;
pub(super) mod artifact;
mod builder;
use super::access;
use crate::agents::{
    Control, Registry, artifacts,
    events::{Command, Outcome, RegisteredTask},
    store::{Record, Scope},
};
use agent::Concurrency;
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsValue, NativeFunction,
    class::{Class, ClassBuilder},
    js_string,
    object::{FunctionObjectBuilder, IntegrityLevel, ObjectInitializer, builtins::JsPromise},
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use builder::Built;

fn invalid(message: &'static str) -> boa_engine::JsError {
    JsNativeError::typ().with_message(message).into()
}

fn missing() -> boa_engine::JsError {
    JsNativeError::reference()
        .with_message("unknown context or task")
        .into()
}

#[derive(Clone, Trace, Finalize, JsData)]
struct Collection {
    owner: String,
    #[unsafe_ignore_trace]
    scope: Scope,
}

fn collection(owner: &str, scope: Scope, ctx: &mut Context) -> JsResult<JsObject> {
    let obj = ObjectInitializer::with_native_data(
        Collection {
            owner: owner.into(),
            scope,
        },
        ctx,
    )
    .function(NativeFunction::from_fn_ptr(create), js_string!("create"), 1)
    .function(NativeFunction::from_fn_ptr(get), js_string!("get"), 1)
    .function(NativeFunction::from_fn_ptr(find), js_string!("find"), 1)
    .build();
    obj.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(obj)
}

pub(super) fn install(object: &JsObject, id: &str, ctx: &mut Context) -> JsResult<()> {
    object.create_data_property_or_throw(
        js_string!("contexts"),
        collection(id, Scope::Contexts, ctx)?,
        ctx,
    )?;
    object.create_data_property_or_throw(
        js_string!("tasks"),
        collection(id, Scope::Tasks, ctx)?,
        ctx,
    )?;
    Ok(())
}

fn resolve(this: &JsValue, ctx: &mut Context) -> JsResult<(Registry, Collection, String)> {
    let c = this
        .as_object()
        .and_then(|o| o.downcast_ref::<Collection>().map(|c| c.clone()))
        .ok_or_else(|| invalid("expected agent collection"))?;
    super::agent::active(&c.owner, "view", ctx)?;
    Ok((
        ctx.get_data::<Registry>()
            .expect("registered agents")
            .clone(),
        c,
        access::policy(ctx).initiator().into(),
    ))
}

fn get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (registry, c, who) = resolve(this, ctx)?;
    let id = args
        .get_or_undefined(0)
        .as_string()
        .and_then(|s| s.to_std_string().ok())
        .ok_or_else(|| invalid("expected ID string"))?;
    if ctx.get_data::<Client>().is_some() {
        let item = worker::read(ctx, &c, Some(id))?.pop().ok_or_else(missing)?;
        return worker::wrap(&c.owner, item, false, ctx);
    }
    let record = registry
        .store
        .borrow()
        .get(&c.owner, &who, &c.scope, &id)
        .ok_or_else(missing)?;
    wrap(record, false, ctx)
}

fn find(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (registry, c, who) = resolve(this, ctx)?;
    if ctx.get_data::<Client>().is_some() {
        let items = worker::read(ctx, &c, None)?;
        return super::agent::filtered(
            args,
            items,
            |item, ctx| {
                super::agent::active(&c.owner, "view", ctx)?;
                worker::wrap(&c.owner, item, false, ctx).map(Some)
            },
            ctx,
        );
    }
    // A JS predicate can register new tasks while iterating.
    let records = registry.store.borrow().find(&c.owner, &who, &c.scope);
    super::agent::filtered(args, records, |r, ctx| wrap(r, false, ctx).map(Some), ctx)
}

fn create(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (registry, c, who) = resolve(this, ctx)?;
    let agent = super::agent::active(&c.owner, "run", ctx)?;
    let request = args
        .get_or_undefined(0)
        .as_object()
        .and_then(|o| o.downcast_ref::<Built>().map(|v| v.clone()))
        .ok_or_else(|| invalid("expected builder result"))?;

    let record = match (&c.scope, request) {
        (Scope::Contexts, Built::Context(mode)) => {
            if ctx.get_data::<Client>().is_some() {
                return worker::create(
                    ctx,
                    &c.owner,
                    crate::agents::requests::Command::CreateContext(mode),
                );
            }
            Record::Context(registry.store.borrow_mut().context(
                &c.owner,
                &who,
                mode.unwrap_or(agent.concurrency),
            ))
        }
        (Scope::Contexts, _) | (_, Built::Context(_)) => {
            return Err(invalid("wrong builder result for collection"));
        }
        (_, Built::Task(ref registration)) => {
            if ctx.get_data::<Client>().is_some() {
                return worker::create(
                    ctx,
                    &c.owner,
                    crate::agents::requests::Command::CreateTask(
                        c.scope.clone(),
                        registration.clone(),
                    ),
                );
            }
            let task = registry
                .prepare_registration(
                    &c.owner,
                    &agent,
                    access::policy(ctx),
                    &c.scope,
                    registration,
                    false,
                )
                .map_err(|e| crate::errors::SporeError::from(e).into_js(ctx))?
                .ok_or_else(missing)?;
            registry
                .publish_registration(&agent, access::policy(ctx), &c.scope, task)
                .map_err(|e| crate::errors::SporeError::from(e).into_js(ctx))?
        }
    };
    wrap(record, true, ctx)
}

#[derive(Trace, Finalize, JsData)]
struct Dialog;

#[derive(Clone, Trace, Finalize, JsData)]
pub(super) enum Task {
    Local(#[unsafe_ignore_trace] std::rc::Rc<RegisteredTask>),
    ById(
        String,
        String,
        #[unsafe_ignore_trace] crate::access::AgentAuthority,
    ),
}

fn dialog(
    owner: &str,
    id: &str,
    concurrency: Concurrency,
    ctx: &mut Context,
) -> JsResult<JsObject> {
    let object = Dialog::from_data(Dialog, ctx)?;
    artifact::install(
        &object,
        artifacts::api::Target::Context(owner.into(), id.into()),
        ctx,
    )?;
    object.create_data_property_or_throw(js_string!("id"), js_string!(id), ctx)?;
    object.create_data_property_or_throw(js_string!("ownerId"), js_string!(owner), ctx)?;
    if ctx.get_data::<Client>().is_some() {
        worker::context_mode(&object, owner, id, ctx)?;
    } else {
        object.create_data_property_or_throw(
            js_string!("concurrency"),
            js_string!(concurrency.as_str()),
            ctx,
        )?;
    }
    object.create_data_property_or_throw(
        js_string!("tasks"),
        collection(owner, Scope::Context(id.into()), ctx)?,
        ctx,
    )?;
    Ok(object)
}

fn task_fields(object: &JsObject, owner: &str, id: &str, ctx: &mut Context) -> JsResult<()> {
    super::memory::install(object, owner, id, ctx)?;
    artifact::install(
        object,
        artifacts::api::Target::Task(owner.into(), id.into()),
        ctx,
    )?;
    object.create_data_property_or_throw(js_string!("id"), js_string!(id), ctx)?;
    object.create_data_property_or_throw(js_string!("ownerId"), js_string!(owner), ctx)?;
    Ok(())
}

fn task_options(
    object: &JsObject,
    created_at: u64,
    metadata: &serde_json::Value,
    priority: i32,
    detached: bool,
    ctx: &mut Context,
) -> JsResult<()> {
    object.create_data_property_or_throw(js_string!("createdAt"), created_at as f64, ctx)?;
    object.create_data_property_or_throw(
        js_string!("metadata"),
        JsValue::from_json(metadata, ctx)?,
        ctx,
    )?;
    object.create_data_property_or_throw(js_string!("priority"), priority, ctx)?;
    object.create_data_property_or_throw(js_string!("detached"), detached, ctx)?;
    Ok(())
}

fn subtasks(object: &JsObject, owner: &str, id: &str, ctx: &mut Context) -> JsResult<()> {
    object.create_data_property_or_throw(
        js_string!("subtasks"),
        collection(owner, Scope::Children(id.into()), ctx)?,
        ctx,
    )?;
    Ok(())
}

fn install_task(object: &JsObject, task: Task, replay: bool, ctx: &mut Context) -> JsResult<()> {
    super::event::install(object, task.clone(), replay, ctx)?;
    object.create_data_property_or_throw(
        js_string!("approvals"),
        approval::collection(task, ctx)?,
        ctx,
    )?;
    Ok(())
}

fn wrap(record: Record, replay: bool, ctx: &mut Context) -> JsResult<JsValue> {
    let object = match record {
        Record::Context(c) => dialog(&c.owner_id, &c.id, c.concurrency, ctx)?,
        Record::Task(record) => {
            let t = &record.task;
            let object = Task::from_data(Task::Local(record.clone()), ctx)?;
            install_task(&object, Task::Local(record.clone()), replay, ctx)?;
            task_fields(&object, &t.owner_id, &t.id, ctx)?;
            object.create_data_property_or_throw(
                js_string!("contextId"),
                js_string!(t.context_id.as_str()),
                ctx,
            )?;
            if let Some(id) = t.parent_id.as_deref() {
                object.create_data_property_or_throw(
                    js_string!("parentId"),
                    js_string!(id),
                    ctx,
                )?;
            }
            task_options(
                &object,
                t.created_at,
                &t.request.metadata,
                t.request.priority,
                t.request.detached,
                ctx,
            )?;
            subtasks(&object, &t.owner_id, &t.id, ctx)?;
            object
        }
    };
    object.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(object.into())
}

fn native(this: &JsValue) -> JsResult<std::rc::Rc<RegisteredTask>> {
    this.as_object()
        .and_then(|o| {
            o.downcast_ref::<Task>().and_then(|t| match &*t {
                Task::Local(record) => Some(record.clone()),
                Task::ById(..) => None,
            })
        })
        .ok_or_else(|| invalid("expected task"))
}

pub(super) fn submit(owner: &str, value: &JsValue, ctx: &mut Context) -> JsResult<JsValue> {
    if let Some((actual, id)) = worker::handle(value) {
        if actual != owner {
            return Err(access::denied_error(ctx));
        }
        worker::request(ctx, owner, crate::agents::requests::Command::Submit(id))?;
        return Ok(value.clone());
    }
    let record = native(value)?;
    super::agent::active(owner, "run", ctx)?;
    let result = ctx
        .get_data::<Registry>()
        .expect("registered agents")
        .submit_task(owner, access::policy(ctx), &record);
    result.map_err(|e| crate::errors::SporeError::from(e).into_js(ctx))?;
    Ok(value.clone())
}

fn delegate(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if let Some((owner, id)) = worker::handle(this) {
        let target = super::agent::id(args.get_or_undefined(0))?;
        worker::request(
            ctx,
            &owner,
            crate::agents::requests::Command::Delegate(id, target),
        )?;
        return Ok(this.clone());
    }
    let record = native(this)?;
    let target = super::agent::id(args.get_or_undefined(0))?;
    let owner = &record.task.owner_id;
    let agent = super::agent::active(owner, "run", ctx)?;
    let registry = ctx.get_data::<Registry>().expect("registered agents");
    registry
        .delegate(&record, &agent, &target, access::policy(ctx))
        .map_err(|e| crate::errors::SporeError::from(e).into_js(ctx))?;
    Ok(this.clone())
}

fn transition(
    record: &std::rc::Rc<RegisteredTask>,
    command: Command,
    ctx: &mut Context,
) -> JsResult<()> {
    let result = ctx
        .get_data::<Registry>()
        .expect("registered agents")
        .store
        .borrow()
        .transition(record, command);
    result.map_err(|e| crate::errors::SporeError::from(e).into_js(ctx))
}

fn control(this: &JsValue, action: Control, ctx: &mut Context) -> JsResult<JsValue> {
    if let Some((owner, id)) = worker::handle(this) {
        return Ok(worker::promise(
            ctx,
            owner,
            crate::agents::requests::Command::Control(id, action),
        )
        .into());
    }
    let record = native(this);
    let registry = ctx
        .get_data::<Registry>()
        .expect("registered agents")
        .clone();
    let caller = access::policy(ctx).clone();
    Ok(JsPromise::from_async_fn(
        async move |ctx| {
            registry
                .control_task(&caller, &record?, action)
                .await
                .map_err(|e| crate::errors::SporeError::from(e).into_js(&mut ctx.borrow_mut()))?;
            Ok(JsValue::undefined())
        },
        ctx,
    )
    .into())
}

pub(super) fn event_args(
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<(String, serde_json::Value)> {
    let kind = args
        .get_or_undefined(0)
        .as_string()
        .and_then(|s| s.to_std_string().ok())
        .ok_or_else(|| invalid("expected event name"))?;
    let data = super::tree(args.get_or_undefined(1), ctx)?;
    Ok((kind, data))
}

fn emit(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if let Some((owner, id)) = worker::handle(this) {
        use crate::agents::requests::{Command, Reply};
        let (kind, data) = event_args(args, ctx)?;
        let reply = worker::request(ctx, &owner, Command::Emit(id, kind, data))?;
        return event_result(!matches!(reply, Reply::InvalidEvent));
    }
    let record = native(this)?;
    let store = ctx
        .get_data::<Registry>()
        .expect("registered agents")
        .store
        .clone();
    access::task(ctx, &record, "emit")?;
    let (kind, data) = event_args(args, ctx)?;
    event_result(emit_event(&record, &store, &kind, data).map_err(|e| e.into_js(ctx))?)
}

pub(super) fn emit_event(
    record: &std::rc::Rc<RegisteredTask>,
    store: &std::cell::RefCell<crate::agents::store::Store>,
    kind: &str,
    data: serde_json::Value,
) -> Result<bool, crate::errors::SporeError> {
    if !record.accepts_event(kind) {
        return Ok(false);
    }
    store.borrow().record(record, kind, data)?;
    Ok(true)
}

pub(super) fn event_result(accepted: bool) -> JsResult<JsValue> {
    if !accepted {
        return Err(invalid("reserved event name or closed task"));
    }
    Ok(JsValue::undefined())
}

fn parent(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if let Some((owner, task)) = worker::handle(this) {
        let parent = worker::field(ctx, &owner, task, "parentId")?;
        let Some(id) = parent.as_string().and_then(|id| id.to_std_string().ok()) else {
            return Ok(JsValue::undefined());
        };
        let c = Collection {
            owner,
            scope: Scope::Tasks,
        };
        return worker::read(ctx, &c, Some(id))?.pop().map_or_else(
            || Ok(JsValue::undefined()),
            |item| worker::wrap(&c.owner, item, false, ctx),
        );
    }
    let record = native(this)?;
    let owner = &record.task.owner_id;
    let id = record.task.parent_id.as_ref();
    let Some(id) = id else {
        return Ok(JsValue::undefined());
    };
    access::task(ctx, &record, "view")?;
    let registry = ctx.get_data::<Registry>().expect("registered agents");
    let record =
        registry
            .store
            .borrow()
            .get(owner, access::policy(ctx).initiator(), &Scope::Tasks, id);
    record.map_or_else(|| Ok(JsValue::undefined()), |r| wrap(r, false, ctx))
}

impl Class for Dialog {
    const NAME: &'static str = "Context";
    const ATTRIBUTES: Attribute = Attribute::empty();
    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class.static_method(
            js_string!("builder"),
            0,
            NativeFunction::from_fn_ptr(builder::context),
        );
        Ok(())
    }
    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(invalid("use Context.builder()"))
    }
}

fn wait_timeout(args: &[JsValue], ctx: &mut Context) -> JsResult<Option<std::time::Duration>> {
    let opts = args.get_or_undefined(0);
    if opts.is_undefined() {
        return Ok(None);
    }
    let opts = super::tree(opts, ctx)?;
    let opts = opts
        .as_object()
        .filter(|o| o.keys().all(|k| k == "timeout"))
        .ok_or_else(|| invalid("expected {timeout}"))?;
    opts.get("timeout")
        .map(|v| {
            let ms = v
                .as_f64()
                .filter(|n| n.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(n))
                .ok_or_else(|| invalid("expected nonnegative integer timeout in milliseconds"))?;
            Ok(std::time::Duration::from_millis(ms as u64))
        })
        .transpose()
}

fn field_value(data: Option<&serde_json::Value>, ctx: &mut Context) -> JsResult<JsValue> {
    let Some(data) = data else {
        return Ok(JsValue::undefined());
    };
    let value = JsValue::from_json(data, ctx)?;
    super::event::freeze(&value, ctx)?;
    Ok(value)
}

impl Class for Task {
    const NAME: &'static str = "Task";
    const ATTRIBUTES: Attribute = Attribute::empty();
    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        for name in [
            "status",
            "executorId",
            "remoteId",
            "remoteContextId",
            "cancelStatus",
            "startedAt",
            "finishedAt",
            "result",
            "error",
            "usage",
            "remaining",
            "limits",
            "window",
        ] {
            let getter = FunctionObjectBuilder::new(
                class.context().realm(),
                NativeFunction::from_copy_closure(move |this, _, ctx| {
                    if let Some((owner, id)) = worker::handle(this) {
                        return worker::field(ctx, &owner, id, name);
                    }
                    let record = native(this)?;
                    access::task(ctx, &record, "view")?;
                    match (name, record.outcome()) {
                        ("window", _) => field_value(record.window.borrow().as_ref(), ctx),
                        ("remaining", _) => {
                            let data = ctx
                                .get_data::<Registry>()
                                .expect("registered agents")
                                .store
                                .borrow()
                                .remaining(&record);
                            field_value(Some(&data), ctx)
                        }
                        ("result", Some(Outcome::Completed(event))) => {
                            field_value(Some(&event.data), ctx)
                        }
                        ("error", Some(Outcome::Failed(_, error))) => {
                            Ok(crate::errors::SporeError::from(error.clone())
                                .object(ctx, [])?
                                .into())
                        }
                        _ => field_value(record.property(name).as_ref(), ctx),
                    }
                }),
            )
            .build();
            class.accessor(js_string!(name), Some(getter), None, Attribute::ENUMERABLE);
        }
        class
            .method(
                js_string!("delegate"),
                1,
                NativeFunction::from_fn_ptr(delegate),
            )
            .method(
                js_string!("wait"),
                0,
                NativeFunction::from_async_fn(async |this, args, ctx| {
                    let timeout = wait_timeout(args, &mut ctx.borrow_mut())?;
                    let wait = async {
                        if let Some((owner, id)) = worker::handle(this) {
                            worker::operation(
                                ctx,
                                owner,
                                crate::agents::requests::Command::Wait(id),
                            )
                            .await
                            .map_err(|e| e.into_js(&mut ctx.borrow_mut()))?;
                            return Ok(());
                        }
                        let record = native(this)?;
                        let caller = access::policy(&ctx.borrow()).clone();
                        record.wait_visible(&caller).await.map_err(|e| {
                            crate::errors::SporeError::from(e).into_js(&mut ctx.borrow_mut())
                        })
                    };
                    if let Some(duration) = timeout {
                        tokio::time::timeout(duration, wait).await.map_err(|_| {
                            crate::errors::SporeError::new(
                                "TimeoutError",
                                "TASK_WAIT_TIMEOUT",
                                "agent",
                                "Task wait timed out",
                            )
                            .into_js(&mut ctx.borrow_mut())
                        })??;
                    } else {
                        wait.await?;
                    }
                    Ok(this.clone())
                }),
            )
            .method(
                js_string!("pause"),
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| control(this, Control::Pause, ctx)),
            )
            .method(
                js_string!("resume"),
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| control(this, Control::Resume, ctx)),
            )
            .method(
                js_string!("send"),
                1,
                NativeFunction::from_async_fn(async |this, args, ctx| {
                    if let Some((owner, id)) = worker::handle(this) {
                        let (message, call_id) =
                            super::model::reply(args.get_or_undefined(0), &mut ctx.borrow_mut())?;
                        worker::operation(
                            ctx,
                            owner,
                            crate::agents::requests::Command::Send(id, message, call_id),
                        )
                        .await
                        .map_err(|e| e.into_js(&mut ctx.borrow_mut()))?;
                        return Ok(JsValue::undefined());
                    }
                    let record = native(this)?;
                    let mut ctx = ctx.borrow_mut();
                    access::task(&mut ctx, &record, "send")?;
                    let (message, call_id) =
                        super::model::reply(args.get_or_undefined(0), &mut ctx)?;
                    let result = ctx
                        .get_data::<Registry>()
                        .expect("registered agents")
                        .store
                        .borrow()
                        .send_input(&record, message, call_id);
                    result.map_err(|e| crate::errors::SporeError::from(e).into_js(&mut ctx))?;
                    Ok(JsValue::undefined())
                }),
            )
            .method(js_string!("emit"), 2, NativeFunction::from_fn_ptr(emit))
            .method(
                js_string!("cancel"),
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| control(this, Control::Cancel, ctx)),
            );
        let getter = FunctionObjectBuilder::new(
            class.context().realm(),
            NativeFunction::from_fn_ptr(parent),
        )
        .build();
        class
            .static_method(
                js_string!("builder"),
                0,
                NativeFunction::from_fn_ptr(builder::task),
            )
            .accessor(
                js_string!("parent"),
                Some(getter),
                None,
                Attribute::ENUMERABLE,
            );
        Ok(())
    }
    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(invalid("use Task.builder()"))
    }
}

pub(super) fn register(ctx: &mut Context) -> JsResult<()> {
    ctx.register_global_class::<artifact::Artifact>()?;
    ctx.register_global_class::<Dialog>()?;
    ctx.register_global_class::<Task>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bindings, errors::SporeError};
    use boa_engine::{Source, builtins::promise::PromiseState, object::builtins::JsPromise};
    use serde_json::json;
    use std::{rc::Rc, sync::Arc};

    fn task(ctx: &mut Context, name: &str) -> Rc<RegisteredTask> {
        let request = Arc::new(agent::Request {
            limits: Default::default(),
            message: Arc::new(inference::llm::Message::Text {
                role: "user".into(),
                content: "Hi".into(),
            }),
            metadata: json!({}),
            priority: 0,
            require_approval: false,
            detached: false,
            tools: None,
        });
        let Ok(Record::Task(record)) = crate::agents::store::Store::default().task(
            "a",
            access::policy(ctx).initiator(),
            &Scope::Tasks,
            Concurrency::Sequential,
            Default::default(),
            request,
            vec![],
            vec![],
        ) else {
            panic!("task expected")
        };
        let obj = wrap(Record::Task(record.clone()), true, ctx).unwrap();
        ctx.register_global_property(js_string!(name), obj, Attribute::empty())
            .unwrap();
        record
    }

    #[test]
    fn input_resumes_once_and_stale_expiry_is_ignored() {
        let ctx = &mut Context::default();
        ctx.insert_data(bindings::Execution(Default::default()));
        ctx.insert_data(Registry::default());
        bindings::errors::register(ctx, false).unwrap();
        ctx.register_global_class::<bindings::event::Event>()
            .unwrap();
        register(ctx).unwrap();
        let t = task(ctx, "t");
        let registry = ctx.get_data::<Registry>().unwrap().clone();
        let store = registry.store.borrow();
        store.transition(&t, Command::Submit).unwrap();
        store
            .transition(&t, Command::Start(Default::default()))
            .unwrap();
        let first = t.started_at.get();
        store
            .transition(
                &t,
                Command::RequireInput(t.phase_id.get(), json!({"question":"Where?"})),
            )
            .unwrap();
        let phase = t.phase_id.get();
        let result=ctx.eval(Source::from_bytes(r#"
            (async () => {
                if((await t.wait())!==t || t.status!=="inputRequired")return false;
                const events=[];
                for await(const e of t.events)events.push(e);
                if(events.at(-1).type!=="inputRequired")return false;
                try {await t.send({message:"x",extra:true});return false;}catch(e){if(!(e instanceof TypeError))throw e;}
                await t.send({message:"here"});
                try {await t.send({message:"duplicate"});return false;}catch(e){if(e.code!=="TASK_INVALID_STATE")throw e;}
                return t.status==="submitted" && t.messages.find().length===2 &&
                    t.messages.find()[1].content==="here" && t.executorId==="a" && t.startedAt>=t.createdAt;
            })()
        "#)).unwrap();
        ctx.run_jobs().unwrap();
        let promise = JsPromise::from_object(result.as_object().unwrap()).unwrap();
        assert!(
            matches!(promise.state(),PromiseState::Fulfilled(v) if v.as_boolean()==Some(true)),
            "{:?}",
            promise.state()
        );
        store
            .transition(&t, Command::Start(Default::default()))
            .unwrap();
        assert_eq!(t.started_at.get(), first);
        store
            .transition(
                &t,
                Command::RequireInput(t.phase_id.get(), json!({"question":"When?"})),
            )
            .unwrap();
        assert!(store.transition(&t, Command::Expire(phase)).is_err());
        store
            .transition(&t, Command::Expire(t.phase_id.get()))
            .unwrap();
        assert_eq!(t.status(), agent::Status::Expired);
        assert!(matches!(t.outcome(),Some(Outcome::Failed(_,e)) if e.code=="TASK_EXPIRED"));
        assert!(!t.finish(
            t.phase_id.get(),
            Ok(json!({"message":{"role":"assistant","content":"late"},"finishReason":"stop"}))
        ));
    }

    #[tokio::test]
    async fn cancellation_deadlines_and_checkpoint_are_isolated() {
        let ctx = &mut Context::default();
        ctx.insert_data(bindings::Execution(Default::default()));
        ctx.register_global_class::<bindings::event::Event>()
            .unwrap();
        register(ctx).unwrap();
        let store = crate::agents::store::Store::default();
        let t = task(ctx, "t");
        let rejected = task(ctx, "r");
        store
            .transition(&rejected, Command::Reject("QUEUE_FULL"))
            .unwrap();
        assert_eq!(rejected.status(), agent::Status::Rejected);
        assert!(store.transition(&rejected, Command::Submit).is_err());
        store.transition(&t, Command::Submit).unwrap();
        let parent = crate::execution::ExecutionContext::default();
        let scope = parent.child(None);
        store.transition(&t, Command::Start(scope.clone())).unwrap();
        let old_phase = t.phase_id.get();
        t.pause_requested.set(true);
        assert_eq!(t.status(), agent::Status::Working);
        store.checkpoint(&t).unwrap();
        assert_eq!(t.wait().await, agent::Status::Paused);
        assert!(scope.run(async {}).await.is_err());
        assert!(parent.run(async {}).await.is_ok());
        store.transition(&t, Command::Resume).unwrap();
        let running = parent.child(None);
        store
            .transition(&t, Command::Start(running.clone()))
            .unwrap();
        let phase = t.phase_id.get();
        assert!(!t.finish(
            old_phase,
            Ok(json!({"message":{"role":"assistant","content":"late"},"finishReason":"stop"}))
        ));
        assert!(
            store
                .transition(&t, Command::RequireInput(old_phase, json!({})))
                .is_err()
        );
        assert_eq!(t.status(), agent::Status::Working);
        store.cancel(t.clone());
        assert!(running.run(async {}).await.is_err());
        assert!(store.transition(&t, Command::Expire(phase)).is_err());
        assert_eq!(t.status(), agent::Status::Canceled);
        let done = task(ctx, "done");
        store.transition(&done, Command::Submit).unwrap();
        store
            .transition(&done, Command::Start(parent.child(None)))
            .unwrap();
        let phase = done.phase_id.get();
        assert!(done.finish(
            done.phase_id.get(),
            Ok(json!({"message":{"role":"assistant","content":"ok"},"finishReason":"stop"}))
        ));
        assert!(store.transition(&done, Command::Expire(phase)).is_err());
        assert_eq!(done.status(), agent::Status::Completed);
    }

    #[test]
    fn every_error_class_survives_direct_calls_and_task_recovery() {
        use agent::registry::errors::{AgentError, CLASSES};
        let ctx = &mut Context::default();
        ctx.insert_data(bindings::Execution(Default::default()));
        bindings::errors::register(ctx, true).unwrap();
        ctx.register_global_class::<bindings::event::Event>()
            .unwrap();
        register(ctx).unwrap();
        let store = crate::agents::store::Store::default();
        let reference = include_str!("../../../../docs/modules/index.md");
        let mut codes = std::collections::BTreeSet::new();
        let mut names = std::collections::BTreeSet::new();
        for &(code, name, kind) in CLASSES {
            let parent = kind.journal_name();
            let ancestor = match parent {
                "ArtifactError" | "RecoveryError" | "A2AError" => "AgentError",
                _ => "SporeError",
            };
            assert!(codes.insert(code) && names.insert(name), "{code}");
            assert!(
                reference.contains(&format!("| `{code}` | `{name}` | `{parent}` |")),
                "{code}"
            );
            let mut error = AgentError::new(kind, code, "test", "failure");
            error.cause = Some(Box::new(error.clone()));
            let saved = error.classes();
            assert_eq!(saved, [name, name]);
            let data = json!(&error);
            let restored = AgentError::restore(&data, &saved).unwrap();
            let legacy =
                AgentError::restore(&data, &["SporeError".into(), "SporeError".into()]).unwrap();
            let id = format!("t_{code}");
            let t = task(ctx, &id);
            store.transition(&t, Command::Submit).unwrap();
            store
                .transition(&t, Command::Start(Default::default()))
                .unwrap();
            assert!(t.finish(t.phase_id.get(), Err(restored)));
            for (prefix, item) in [("direct", error), ("legacy", legacy)] {
                let obj = SporeError::from(item)
                    .into_js(ctx)
                    .as_opaque()
                    .unwrap()
                    .clone();
                ctx.register_global_property(
                    js_string!(format!("{prefix}_{code}")),
                    obj,
                    Attribute::empty(),
                )
                .unwrap();
            }
            let check = format!(
                r#"
                [direct_{code}, legacy_{code}, {id}.error].every(e =>
                    [e, e.cause].every(x => x.name === "{name}" && x.code === "{code}" &&
                        x instanceof {name} && x instanceof {parent} && x instanceof {ancestor} &&
                        x instanceof SporeError && x instanceof Error &&
                        Object.getPrototypeOf({name}.prototype) === {parent}.prototype))
            "#
            );
            assert_eq!(
                ctx.eval(Source::from_bytes(&check)).unwrap().as_boolean(),
                Some(true),
                "{code}"
            );
        }
    }

    #[test]
    fn stored_results_and_failures_are_visible_without_a_subscriber() {
        let ctx = &mut Context::default();
        ctx.insert_data(bindings::Execution(Default::default()));
        bindings::errors::register(ctx, false).unwrap();
        ctx.register_global_class::<bindings::event::Event>()
            .unwrap();
        register(ctx).unwrap();
        let structured = task(ctx, "structured");
        let partial = task(ctx, "partial");
        let failed = task(ctx, "failed");
        let store = crate::agents::store::Store::default();
        for record in [&structured, &partial, &failed] {
            store.transition(record, Command::Submit).unwrap();
            store
                .transition(record, Command::Start(Default::default()))
                .unwrap();
        }
        let reply = json!({"message":{"role":"assistant","content":"{\"qty\":42}"},"finishReason":"stop","json":{"qty":42},"usage":{"totalTokens":3}});
        assert!(!structured.finish(
            structured.phase_id.get(),
            Ok(json!({"message":{"role":"assistant","content":""},"finishReason":"tool_calls"}))
        ));
        let mut truncated = reply.clone();
        truncated["finishReason"] = json!("length");
        assert!(!structured.finish(structured.phase_id.get(), Ok(truncated)));
        assert_eq!(structured.len(), 4);
        let canceled = task(ctx, "canceled");
        store.cancel(canceled.clone());
        assert!(!canceled.finish(canceled.phase_id.get(), Ok(reply.clone())));
        assert_eq!(canceled.len(), 3);
        assert!(structured.finish(structured.phase_id.get(), Ok(reply.clone())));
        store.cancel(structured.clone());
        assert!(!structured.finish(structured.phase_id.get(), Ok(reply.clone())));
        assert!(partial.finish(
            partial.phase_id.get(),
            Ok(json!({"message":{"role":"assistant","content":"part"},"finishReason":"length"}))
        ));
        assert!(failed.finish(
            failed.phase_id.get(),
            Err(SporeError::new("ModelError", "MODEL_TIMEOUT", "model", "Model timed out").into())
        ));
        assert!(!failed.finish(failed.phase_id.get(), Ok(reply)));
        let result=ctx.eval(Source::from_bytes(r#"
            (async () => {
                const t = await structured.wait();
                const events = t.events.find();
                const last = events.at(-1);
                const r = t.result;
                return t === structured && t.status === "completed" && t.error === undefined &&
                    events.map(e=>e.type).join() === "status,message,status,status,message,status,final" &&
                    last.timestamp === t.finishedAt && Object.isFrozen(r.json) && r.json.qty === 42 &&
                    JSON.stringify(r) === JSON.stringify(t.events.get(last.id).data) &&
                    t.messages.get(r.message.id).content === '{"qty":42}' &&
                    t.messages.find().length === 2 && !("usage" in r) &&
                    partial.result.finishReason === "length" && partial.result.message.content === "part" &&
                    !("json" in partial.result) && (await failed.wait()) === failed &&
                    failed.status === "failed" && failed.result === undefined && failed.error instanceof ModelError &&
                    failed.error.code === "MODEL_TIMEOUT" && failed.events.find().every(e=>e.type!=="final") &&
                    failed.events.find()[4].data.fatal && failed.events.find()[4].data.error.code === failed.error.code;
            })()
        "#)).unwrap();
        ctx.run_jobs().unwrap();
        let promise = JsPromise::from_object(result.as_object().unwrap()).unwrap();
        assert!(
            matches!(promise.state(),PromiseState::Fulfilled(v) if v.as_boolean()==Some(true)),
            "{:?}",
            promise.state()
        );
    }
}
