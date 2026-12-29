mod builder;
mod entries;
mod errors;
mod links;
mod scopes;
use super::{access, agent::filtered};
use crate::{
    executor::fiber,
    memory::{Area, Attachment, Registry, Scratch, View},
};
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsValue, NativeFunction,
    class::{Class, ClassBuilder},
    js_string,
    object::{IntegrityLevel, ObjectInitializer},
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
pub(super) use entries::MemoryEntry;
use std::sync::Arc;

#[derive(Trace, Finalize, JsData)]
pub(super) struct Memory(#[unsafe_ignore_trace] Area);

fn invalid(message: &'static str) -> boa_engine::JsError {
    JsNativeError::typ().with_message(message).into()
}

fn registry(ctx: &Context) -> Arc<Registry> {
    ctx.get_data::<Arc<Registry>>()
        .expect("registered memory")
        .clone()
}

fn wait<T>(
    ctx: &mut Context,
    op: impl Future<Output = Result<T, crate::memory::MemoryError>>,
) -> JsResult<T> {
    fiber::wait(ctx, op)
        .map_err(|_| JsNativeError::error().with_message("memory request interrupted"))?
        .map_err(|error| errors::into_js(error, ctx))
}

fn resource_id(args: &[JsValue]) -> JsResult<String> {
    if args.len() != 1 {
        return Err(invalid("expected a single ID"));
    }
    args.get_or_undefined(0)
        .as_string()
        .and_then(|s| s.to_std_string().ok())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("expected a memory ID string")
                .into()
        })
}

fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = resource_id(args)?;
    let unknown = || JsNativeError::reference().with_message(format!("unknown memory '{id}'"));
    let registry = ctx
        .get_data::<Arc<Registry>>()
        .filter(|r| {
            (r.resources.contains_key(&id) || access::policy(ctx).owns_snapshot(&id))
                && access::visible(ctx, "memory", &id)
        })
        .cloned()
        .ok_or_else(unknown)?;
    let active = wait(ctx, registry.active(&id))?;
    if !active || !access::policy(ctx).visible("memory", &id) {
        return Err(unknown().into());
    }
    handle(id, None, ctx)
}

#[derive(Default, Trace, Finalize, JsData)]
struct Builder {
    id: Option<String>,
    limit: Option<u32>,
}

fn builder(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if !args.is_empty() {
        return Err(invalid("Memory.builder takes no arguments"));
    }
    let set_id = NativeFunction::from_fn_ptr(|this, args, _| {
        let id = resource_id(args)?;
        if id.contains('*') {
            return Err(invalid("invalid memory ID"));
        }
        let obj = this
            .as_object()
            .ok_or_else(|| invalid("expected Memory builder"))?;
        obj.downcast_mut::<Builder>()
            .ok_or_else(|| invalid("expected Memory builder"))?
            .id = Some(id);
        Ok(this.clone())
    });
    let set_limit = NativeFunction::from_fn_ptr(|this, args, _| {
        let limit = args
            .first()
            .and_then(JsValue::as_number)
            .filter(|n| args.len() == 1 && *n > 0. && *n as u32 as f64 == *n)
            .ok_or_else(|| invalid("expected a positive integer entry limit"))?;
        let obj = this
            .as_object()
            .ok_or_else(|| invalid("expected Memory builder"))?;
        obj.downcast_mut::<Builder>()
            .ok_or_else(|| invalid("expected Memory builder"))?
            .limit = Some(limit as u32);
        Ok(this.clone())
    });
    let build = NativeFunction::from_fn_ptr(|this, args, ctx| {
        if !args.is_empty() {
            return Err(invalid("build takes no arguments"));
        }
        let obj = this
            .as_object()
            .ok_or_else(|| invalid("expected Memory builder"))?;
        let draft = obj
            .downcast_ref::<Builder>()
            .ok_or_else(|| invalid("expected Memory builder"))?;
        let id = draft
            .id
            .clone()
            .ok_or_else(|| invalid("memory ID required"))?;
        if ctx
            .get_data::<Arc<Registry>>()
            .is_some_and(|db| db.resources.contains_key(&id))
            || access::policy(ctx).owns_snapshot(&id)
        {
            return Err(invalid("memory ID already registered"));
        }
        let notes = Scratch::new(id.clone(), draft.limit.unwrap_or(100) as usize);
        handle(id, Some(notes), ctx)
    });
    Ok(ObjectInitializer::with_native_data(Builder::default(), ctx)
        .function(set_id, js_string!("setId"), 1)
        .function(set_limit, js_string!("setMaxEntries"), 1)
        .function(build, js_string!("build"), 0)
        .build()
        .into())
}

pub(super) fn attachment(args: &[JsValue], ctx: &Context) -> JsResult<Attachment> {
    let [value] = args else {
        return Err(invalid("expected one memory"));
    };
    let area = value
        .as_object()
        .and_then(|o| o.downcast_ref::<Memory>().map(|m| m.0.clone()))
        .filter(|a| a.task.is_none())
        .ok_or_else(|| invalid("expected a local memory or private snapshot"))?;
    if let Some(notes) = area.scratch {
        return Ok(Attachment::Local(notes));
    }
    if access::policy(ctx).owns_snapshot(&area.resource) {
        return Ok(Attachment::Snapshot(area.resource));
    }
    Err(invalid("configured memory requires an agent binding"))
}

fn handle(id: String, scratch: Option<Arc<Scratch>>, ctx: &mut Context) -> JsResult<JsValue> {
    let area = Area {
        resource: id.clone(),
        kind: if scratch.is_some() { "local" } else { "shared" },
        scratch,
        subject: String::new(),
        task: None,
        tool: None,
    };
    let handle = Memory::from_data(Memory(area.clone()), ctx)?;
    handle.create_data_property_or_throw(js_string!("id"), js_string!(id.as_str()), ctx)?;
    if area.scratch.is_none() {
        scopes::install(&handle, &id, ctx)?;
    }
    entries::install(&handle, area, ctx)?;
    handle.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(handle.into())
}

fn snapshot(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if !args.is_empty() {
        return Err(invalid("clone takes no arguments"));
    }
    let area = this
        .as_object()
        .and_then(|o| o.downcast_ref::<Memory>().map(|m| m.0.clone()))
        .ok_or_else(|| invalid("expected memory or a task memory view"))?;
    Ok(boa_engine::object::builtins::JsPromise::from_async_fn(
        async move |ctx| {
            let entries = entries::Entries(area);
            let (policy, revision, scratch) = entries.authorize(&mut ctx.borrow_mut(), "clone")?;
            if let Some(notes) = scratch {
                let copy = notes.snapshot();
                return handle(copy.id.clone(), Some(copy), &mut ctx.borrow_mut());
            }
            let db = registry(&ctx.borrow());
            let result = db.snapshot(&entries.0, &policy, revision).await;
            let mut ctx = ctx.borrow_mut();
            let id = result.map_err(|e| errors::into_js(e, &mut ctx))?;
            entries.authorize(&mut ctx, "read")?;
            entries.authorize(&mut ctx, "clone")?;
            // Install the private grant only in this context, never in the group's shared grants.
            let mut execution = ctx
                .get_data::<access::Execution>()
                .expect("registered execution")
                .0
                .clone();
            execution.access.own_snapshot(id.clone());
            ctx.insert_data(access::Execution(execution));
            handle(id, None, &mut ctx)
        },
        ctx,
    )
    .into())
}

fn forget_user(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let subject = resource_id(args)?;
    if subject.contains('*') {
        return Err(invalid("expected an exact principal ID"));
    }
    let id = this
        .as_object()
        .and_then(|o| o.downcast_ref::<Memory>().map(|m| m.0.clone()))
        .filter(|area| area.scratch.is_none() && area.task.is_none())
        .ok_or_else(|| invalid("expected configured memory"))?
        .resource;
    let db = registry(ctx);
    Ok(boa_engine::object::builtins::JsPromise::from_async_fn(
        async move |ctx| {
            let policy = access::policy(&ctx.borrow()).clone();
            db.forget_user(&id, &subject, &policy)
                .await
                .map_err(|error| errors::into_js(error, &mut ctx.borrow_mut()))?;
            Ok(JsValue::undefined())
        },
        ctx,
    )
    .into())
}

impl Class for Memory {
    const NAME: &'static str = "Memory";
    const ATTRIBUTES: Attribute = Attribute::empty();
    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class.static_method(
            js_string!("builder"),
            0,
            NativeFunction::from_fn_ptr(builder),
        );
        class.static_method(js_string!("get"), 1, NativeFunction::from_fn_ptr(get));
        class.method(
            js_string!("forgetUser"),
            1,
            NativeFunction::from_fn_ptr(forget_user),
        );
        class.method(
            js_string!("clone"),
            0,
            NativeFunction::from_fn_ptr(snapshot),
        );
        Ok(())
    }
    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ()
            .with_message("use Memory.get(id) or Memory.builder()")
            .into())
    }
}

#[derive(Trace, Finalize, JsData)]
struct TaskMemory {
    owner: String,
    task: String,
}

fn task_view(owner: &str, task: &str, id: &str, ctx: &mut Context) -> JsResult<Option<View>> {
    use crate::agents::requests::{Command, Reply};
    if ctx
        .get_data::<Arc<Registry>>()
        .is_some_and(|db| db.resources.contains_key(id))
        && !access::policy(ctx).enforce("memory", id, "read")
    {
        return Ok(None);
    }
    if ctx.get_data::<crate::agents::requests::Client>().is_none() {
        let agents = ctx
            .get_data::<crate::agents::Registry>()
            .expect("registered agents");
        let caller = access::policy(ctx);
        use crate::agents::store::{Record, Scope};
        let Some(Record::Task(record)) =
            agents
                .store
                .borrow()
                .get(owner, caller.initiator(), &Scope::Tasks, task)
        else {
            return Ok(None);
        };
        return Ok(agents.attached_memory(&record, caller, id, 0));
    }
    let Reply::Memory(view) =
        super::task::worker::request(ctx, owner, Command::Memory(task.into(), id.into()))?
    else {
        unreachable!()
    };
    Ok(view)
}

fn task_get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (owner, task) = this
        .as_object()
        .and_then(|o| {
            o.downcast_ref::<TaskMemory>()
                .map(|m| (m.owner.clone(), m.task.clone()))
        })
        .ok_or_else(|| JsNativeError::typ().with_message("expected task memory"))?;
    let id = resource_id(args)?;
    let unknown = || JsNativeError::reference().with_message(format!("unknown task memory '{id}'"));
    let view = task_view(&owner, &task, &id, ctx)?.ok_or_else(unknown)?;
    if !view.policy.enforce("memory", &id, "read") {
        return Err(unknown().into());
    }
    let mode = if view.writable && view.policy.permitted("memory", &id, "write") {
        "read-write"
    } else {
        "read"
    };
    let scope = view.kind();
    let area = Area {
        resource: id.clone(),
        kind: scope,
        scratch: None,
        subject: view.subject,
        task: Some((owner, task)),
        tool: None,
    };
    let object = ObjectInitializer::with_native_data(Memory(area.clone()), ctx)
        .function(
            NativeFunction::from_fn_ptr(snapshot),
            js_string!("clone"),
            0,
        )
        .property(
            js_string!("id"),
            js_string!(id.as_str()),
            Attribute::ENUMERABLE,
        )
        .property(
            js_string!("scope"),
            js_string!(scope),
            Attribute::ENUMERABLE,
        )
        .property(
            js_string!("access"),
            js_string!(mode),
            Attribute::ENUMERABLE,
        )
        .build();
    entries::install(&object, area, ctx)?;
    object.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(object.into())
}

pub(super) fn install(
    object: &JsObject,
    owner: &str,
    task: &str,
    ctx: &mut Context,
) -> JsResult<()> {
    if !ctx.has_global_class::<Memory>() {
        return Ok(());
    }
    let collection = ObjectInitializer::with_native_data(
        TaskMemory {
            owner: owner.into(),
            task: task.into(),
        },
        ctx,
    )
    .function(NativeFunction::from_fn_ptr(task_get), js_string!("get"), 1)
    .build();
    collection.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    object.create_data_property_or_throw(js_string!("memory"), collection, ctx)?;
    Ok(())
}
