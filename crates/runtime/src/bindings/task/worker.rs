use super::*;
use crate::{
    agents::requests::{Client, Command, Info, Reply, Request},
    executor::fiber,
};

pub(in crate::bindings) fn request(
    ctx: &mut Context,
    owner: &str,
    command: Command,
) -> JsResult<Reply> {
    let tx = ctx.get_data::<Client>().expect("worker registry").clone();
    fiber::wait(ctx, Request::send(&tx, owner.into(), command))
        .map_err(|_| JsNativeError::error().with_message("registry request interrupted"))?
        .map_err(|error| crate::errors::SporeError::from(error).into_js(ctx))
}

// Only a genuinely pending operation yields the JS turn to the agent scheduler.
pub(in crate::bindings) fn operation(
    ctx: &std::cell::RefCell<&mut Context>,
    owner: String,
    command: Command,
) -> impl Future<Output = Result<Reply, crate::errors::SporeError>> + use<> {
    start(&ctx.borrow(), owner, command)
}

fn start(
    ctx: &Context,
    owner: String,
    command: Command,
) -> impl Future<Output = Result<Reply, crate::errors::SporeError>> + use<> {
    let tx = ctx.get_data::<Client>().unwrap().clone();
    let (ack, started) = tokio::sync::oneshot::channel();
    let mut result = Box::pin(async move {
        Request::dispatch(&tx, owner, command, Some(ack))
            .await
            .map_err(crate::errors::SporeError::from)
    });
    let ready = fiber::wait(ctx, async {
        tokio::select! {
            biased;
            answer = &mut result => Some(answer),
            _ = started => None,
        }
    });
    async move {
        match ready {
            Ok(Some(answer)) => answer,
            Ok(None) => result.await,
            Err(_) => Err(crate::errors::SporeError::new(
                "AgentError",
                "AGENT_DISPOSED",
                "agent",
                "Registry request interrupted",
            )),
        }
    }
}

pub(in crate::bindings) fn promise(
    ctx: &mut Context,
    owner: String,
    command: Command,
) -> JsPromise {
    let result = start(ctx, owner, command);
    JsPromise::from_async_fn(
        async move |ctx| {
            result.await.map_err(|e| e.into_js(&mut ctx.borrow_mut()))?;
            Ok(JsValue::undefined())
        },
        ctx,
    )
}

pub(super) fn create(ctx: &mut Context, owner: &str, command: Command) -> JsResult<JsValue> {
    let Reply::Records(mut items) = request(ctx, owner, command)? else {
        unreachable!()
    };
    wrap(owner, items.pop().ok_or_else(missing)?, true, ctx)
}

pub(super) fn read(ctx: &mut Context, c: &Collection, id: Option<String>) -> JsResult<Vec<Info>> {
    let Reply::Records(items) = request(ctx, &c.owner, Command::Read(c.scope.clone(), id))? else {
        unreachable!()
    };
    Ok(items)
}

fn getter(
    object: &JsObject,
    name: &'static str,
    read: NativeFunction,
    ctx: &mut Context,
) -> JsResult<()> {
    let get = FunctionObjectBuilder::new(ctx.realm(), read).build();
    object.define_property_or_throw(
        js_string!(name),
        boa_engine::property::PropertyDescriptor::builder()
            .get(get)
            .enumerable(true),
        ctx,
    )?;
    Ok(())
}

pub(super) fn context_mode(
    object: &JsObject,
    owner: &str,
    id: &str,
    ctx: &mut Context,
) -> JsResult<()> {
    let read = NativeFunction::from_copy_closure_with_captures(
        |_, _, (owner, id), ctx| {
            let Reply::Records(mut rows) =
                request(ctx, owner, Command::Read(Scope::Contexts, Some(id.clone())))?
            else {
                unreachable!()
            };
            let Some(Info::Context { concurrency, .. }) = rows.pop() else {
                return Err(missing());
            };
            Ok(js_string!(concurrency.as_str()).into())
        },
        (owner.to_owned(), id.to_owned()),
    );
    getter(object, "concurrency", read, ctx)
}

pub(super) fn wrap(owner: &str, item: Info, replay: bool, ctx: &mut Context) -> JsResult<JsValue> {
    let object = match item {
        Info::Context { id, concurrency } => dialog(owner, &id, concurrency, ctx)?,
        Info::Task {
            id,
            parent,
            authority,
            ..
        } => {
            let task = Task::ById(owner.into(), id.clone(), authority);
            let object = Task::from_data(task.clone(), ctx)?;
            install_task(&object, task, replay, ctx)?;
            task_fields(&object, owner, &id, ctx)?;
            for name in [
                "contextId",
                "parentId",
                "createdAt",
                "metadata",
                "priority",
                "detached",
            ] {
                if name == "parentId" && parent.is_none() {
                    continue;
                }
                let read = NativeFunction::from_copy_closure(move |this, _, ctx| {
                    let (owner, id) = handle(this).ok_or_else(missing)?;
                    field(ctx, &owner, id, name)
                });
                getter(&object, name, read, ctx)?;
            }
            subtasks(&object, owner, &id, ctx)?;
            object
        }
    };
    object.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(object.into())
}

pub(super) fn handle(this: &JsValue) -> Option<(String, String)> {
    let object = this.as_object()?;
    match &*object.downcast_ref::<Task>()? {
        Task::ById(owner, id, _) => Some((owner.clone(), id.clone())),
        Task::Local(_) => None,
    }
}

pub(super) fn field(
    ctx: &mut Context,
    owner: &str,
    id: String,
    name: &'static str,
) -> JsResult<JsValue> {
    match request(ctx, owner, Command::Field(id, name))? {
        Reply::Field(Some(data)) if name == "metadata" => JsValue::from_json(&data, ctx),
        Reply::Field(data) => field_value(data.as_ref(), ctx),
        Reply::TaskError(error) => Ok(crate::errors::SporeError::from(error)
            .object(ctx, [])?
            .into()),
        _ => unreachable!(),
    }
}

pub(in crate::bindings) fn events(
    owner: &str,
    task: &str,
    id: Option<String>,
    messages: bool,
    ctx: &mut Context,
) -> JsResult<Vec<std::sync::Arc<agent::Event>>> {
    let Reply::Events(events) = request(ctx, owner, Command::History(task.into(), id, messages))?
    else {
        unreachable!()
    };
    Ok(events)
}
