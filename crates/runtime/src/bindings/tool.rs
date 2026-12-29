use crate::{
    agents::{events::RegisteredTask, store::Store},
    errors::SporeError,
    execution::ExecutionContext,
    tools::{ContextField, worker::Client},
};
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsResult, JsValue, NativeFunction,
    class::{Class, ClassBuilder},
    js_string,
    object::{
        IntegrityLevel, ObjectInitializer,
        builtins::{JsPromise, JsUint8Array},
    },
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc, sync::Arc};
use tokio::sync::{mpsc, oneshot};

#[derive(Trace, Finalize, JsData)]
pub(super) struct Tool(String);

fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = args
        .get_or_undefined(0)
        .as_string()
        .and_then(|s| s.to_std_string().ok())
        .ok_or_else(|| JsNativeError::typ().with_message("expected a tool ID string"))?;
    if !ctx
        .get_data::<Client>()
        .is_some_and(|calls| calls.allowed.contains(&id))
        || !super::access::visible(ctx, "tool", &id)
    {
        return Err(JsNativeError::reference()
            .with_message(format!("unknown tool '{id}'"))
            .into());
    }
    Ok(Tool::from_data(Tool(id), ctx)?.into())
}

fn resolve(this: &JsValue, ctx: &Context) -> JsResult<(String, Client)> {
    let id = this
        .as_object()
        .and_then(|o| o.downcast_ref::<Tool>().map(|t| t.0.clone()))
        .ok_or_else(|| JsNativeError::typ().with_message("expected Tool"))?;
    let calls = ctx
        .get_data::<Client>()
        .filter(|c| c.allowed.contains(&id))
        .ok_or_else(|| JsNativeError::reference().with_message("unknown tool"))?;
    Ok((id, calls.clone()))
}

fn call(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsPromise> {
    let (id, calls) = resolve(this, ctx)?;
    let args = super::codec::tree(args.get_or_undefined(0), ctx)?;
    let request = calls.request(id, Some(args));
    Ok(JsPromise::from_async_fn(
        async move |ctx| {
            let output = request
                .await
                .map_err(|e| e.into_js(&mut ctx.borrow_mut()))?;
            JsValue::from_json(&output, &mut ctx.borrow_mut())
        },
        ctx,
    ))
}

impl Class for Tool {
    const NAME: &'static str = "Tool";
    const ATTRIBUTES: Attribute = Attribute::empty();
    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class
            .static_method(js_string!("get"), 1, NativeFunction::from_fn_ptr(get))
            .method(
                js_string!("definition"),
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| {
                    let (id, calls) = resolve(this, ctx)?;
                    super::access::enforce(ctx, "tool", &id, "view")?;
                    if let Some(definition) = calls.registry[&id].local_definition() {
                        return JsValue::from_json(definition, ctx);
                    }
                    Ok(JsPromise::from_async_fn(
                        async move |ctx| {
                            let definition = calls
                                .request(id, None)
                                .await
                                .map_err(|e| e.into_js(&mut ctx.borrow_mut()))?;
                            JsValue::from_json(&definition, &mut ctx.borrow_mut())
                        },
                        ctx,
                    )
                    .into())
                }),
            )
            .method(
                js_string!("call"),
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    Ok(call(this, args, ctx)
                        .or_else(|e| JsPromise::reject(e, ctx))?
                        .into())
                }),
            );
        Ok(())
    }
    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ().with_message("use Tool.get(id)").into())
    }
}

// A context handle must not pass the plain JSON check for tool results.
#[derive(Trace, Finalize, JsData)]
struct ToolContext;

pub(crate) struct Call {
    pub id: String,
    pub scope: ExecutionContext,
    pub task: Option<Rc<RegisteredTask>>,
    pub store: Rc<RefCell<Store>>,
}

type Request = Box<dyn FnOnce(&Call) + Send>;

// Only immutable identifiers and a route back to the caller cross threads.
pub(crate) struct Remote {
    id: String,
    scope: ExecutionContext,
    task: Option<[String; 3]>,
    requests: mpsc::Sender<Request>,
}

fn ids(record: &RegisteredTask) -> [&str; 3] {
    [
        record.executor_id(),
        &record.task.id,
        &record.task.context_id,
    ]
}

impl Remote {
    pub fn new(call: &Call) -> (Arc<Self>, mpsc::Receiver<Request>) {
        let (requests, rx) = mpsc::channel(1);
        let remote = Self {
            id: call.id.clone(),
            scope: call.scope.clone(),
            task: call.task.as_deref().map(|t| ids(t).map(str::to_owned)),
            requests,
        };
        (Arc::new(remote), rx)
    }

    pub fn context(
        self: &Arc<Self>,
        fields: &BTreeSet<ContextField>,
        ctx: &mut Context,
    ) -> JsResult<Option<JsValue>> {
        build_context(
            fields,
            &self.id,
            self.task.as_ref().map(|t| t.each_ref().map(String::as_str)),
            Handle::Remote(Arc::downgrade(self)),
            ctx,
        )
    }

    pub fn active(&self) -> bool {
        !self.requests.is_closed() && !self.scope.is_stopped()
    }
}

// A long-lived handler may save its argument. Only the waiting caller keeps it live.
#[derive(Clone, Trace, Finalize)]
enum Handle {
    Local(#[unsafe_ignore_trace] std::rc::Weak<Call>),
    Remote(#[unsafe_ignore_trace] std::sync::Weak<Remote>),
}

fn cancelled() -> SporeError {
    SporeError::new("ToolError", "TOOL_CANCELLED", "tool", "Tool call ended")
}

impl Handle {
    fn active(&self, ctx: &mut Context) -> JsResult<ExecutionContext> {
        match self {
            Self::Local(call) => call.upgrade().map(|c| c.scope.clone()),
            Self::Remote(call) => call
                .upgrade()
                .filter(|c| c.active())
                .map(|c| c.scope.clone()),
        }
        .filter(|scope| !scope.is_stopped())
        .ok_or_else(|| cancelled().into_js(ctx))
    }

    fn task<T: Send + 'static>(
        &self,
        action: &'static str,
        ctx: &mut Context,
        work: impl FnOnce(&Call, &Rc<RegisteredTask>) -> Result<T, SporeError> + Send + 'static,
    ) -> JsResult<T> {
        let access = self
            .active(ctx)?
            .access
            .delegate(super::access::policy(ctx));
        let perform = move |call: &Call| {
            let task = call.task.as_ref().expect("task-only method");
            if call.scope.is_stopped() {
                return Err(cancelled());
            }
            if !task.can_access(&access, action) {
                return Err(crate::access::denied());
            }
            work(call, task)
        };
        match self {
            Self::Local(call) => perform(&call.upgrade().expect("active local call")),
            Self::Remote(call) => {
                let call = call.upgrade().ok_or_else(|| cancelled().into_js(ctx))?;
                let (reply, result) = oneshot::channel();
                let request = Box::new(move |call: &Call| {
                    if !reply.is_closed() {
                        let _ = reply.send(perform(call));
                    }
                });
                crate::executor::fiber::wait(ctx, async {
                    call.requests.send(request).await.map_err(|_| cancelled())?;
                    result.await.map_err(|_| cancelled())?
                })
                .unwrap_or_else(|_| Err(cancelled()))
            }
        }
        .map_err(|e| e.into_js(ctx))
    }
}

fn read_artifact(
    _: &JsValue,
    args: &[JsValue],
    handle: &Handle,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    handle.active(ctx)?;
    let mut selector = super::tree(args.get_or_undefined(0), ctx)?;
    // A JS integer may also be represented as a floating-point JSON number.
    if let Some(n) = selector
        .get("version")
        .and_then(|v| v.as_f64())
        .filter(|n| *n == *n as u32 as f64)
    {
        selector["version"] = (n as u32).into();
    }
    let file = handle.task("view", ctx, move |call, task| {
        if task.outcome().is_some() {
            return Err(crate::agents::artifacts::error("TASK_CLOSED").into());
        }
        let version = call.store.borrow().tool_artifact(task, selector)?;
        if version.file.size > task.limits().max_artifact_bytes as usize {
            return Err(crate::agents::artifacts::error("ARTIFACT_TOO_LARGE").into());
        }
        Ok(version.file.clone())
    })?;
    Ok(JsPromise::from_async_fn(
        async move |ctx| {
            let data = file
                .read_async()
                .await
                .map_err(|e| crate::errors::SporeError::from(e).into_js(&mut ctx.borrow_mut()))?;
            Ok(JsUint8Array::from_iter(data, &mut ctx.borrow_mut())?.into())
        },
        ctx,
    )
    .into())
}

pub(crate) fn context(
    fields: &BTreeSet<ContextField>,
    call: &Rc<Call>,
    ctx: &mut Context,
) -> JsResult<Option<JsValue>> {
    build_context(
        fields,
        &call.id,
        call.task.as_deref().map(ids),
        Handle::Local(Rc::downgrade(call)),
        ctx,
    )
}

fn build_context(
    fields: &BTreeSet<ContextField>,
    id: &str,
    task: Option<[&str; 3]>,
    handle: Handle,
    ctx: &mut Context,
) -> JsResult<Option<JsValue>> {
    use ContextField::*;
    if fields.is_empty() {
        return Ok(None);
    }
    let mut obj = ObjectInitializer::with_native_data(ToolContext, ctx);
    if fields.contains(&CallId) {
        obj.property(js_string!("callId"), js_string!(id), Attribute::ENUMERABLE);
    }
    if fields.contains(&RemainingMs) {
        obj.function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, handle: &Handle, ctx| {
                    let at = handle.active(ctx)?.deadline().expect("tool deadline");
                    Ok((at
                        .saturating_duration_since(tokio::time::Instant::now())
                        .as_millis() as f64)
                        .into())
                },
                handle.clone(),
            ),
            js_string!("remainingMs"),
            0,
        );
    }
    if let Some([agent, task, context]) = task {
        for (field, key, id) in [
            (AgentId, "agentId", agent),
            (TaskId, "taskId", task),
            (ContextId, "contextId", context),
        ] {
            if fields.contains(&field) {
                obj.property(js_string!(key), js_string!(id), Attribute::ENUMERABLE);
            }
        }
        if fields.contains(&ReadArtifact) {
            obj.function(
                NativeFunction::from_copy_closure_with_captures(read_artifact, handle.clone()),
                js_string!("readArtifact"),
                1,
            );
        }
        if fields.contains(&Emit) {
            obj.function(
                NativeFunction::from_copy_closure_with_captures(
                    |_, args, handle: &Handle, ctx| {
                        handle.active(ctx)?;
                        let (kind, data) = super::task::event_args(args, ctx)?;
                        let accepted = handle.task("emit", ctx, move |call, task| {
                            let data = serde_json::json!({"callId":call.id,"data":data});
                            super::task::emit_event(task, &call.store, &kind, data)
                        })?;
                        super::task::event_result(accepted)
                    },
                    handle.clone(),
                ),
                js_string!("emit"),
                2,
            );
        }
    }
    let obj = obj.build();
    obj.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(Some(obj.into()))
}
