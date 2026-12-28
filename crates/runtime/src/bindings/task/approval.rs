use super::*;
use crate::agents::events::ApprovalInfo;
use crate::agents::requests::{Command as WorkerCommand, Reply};

#[derive(Trace, Finalize, JsData)]
struct Approvals(Task);

#[derive(Clone, Trace, Finalize, JsData)]
struct Handle {
    task: Task,
    id: String,
}

fn handle(this: &JsValue) -> JsResult<Handle> {
    this.as_object()
        .and_then(|o| o.downcast_ref::<Handle>().map(|h| h.clone()))
        .ok_or_else(|| invalid("expected approval"))
}

fn missing_approval() -> boa_engine::JsError {
    JsNativeError::reference()
        .with_message("unknown approval")
        .into()
}

async fn decide(
    this: &JsValue,
    reason: Option<String>,
    ctx: &std::cell::RefCell<&mut Context>,
) -> JsResult<JsValue> {
    let h = handle(this)?;
    match &h.task {
        Task::Local(task) => {
            let mut ctx = ctx.borrow_mut();
            access::task(&mut ctx, task, "approve")?;
            let item = task.approval(&h.id).ok_or_else(missing_approval)?;
            transition(task, Command::Decide(item, reason), &mut ctx)?;
        }
        Task::ById(owner, id, ..) => {
            worker::operation(
                ctx,
                owner.clone(),
                WorkerCommand::Decide(id.clone(), h.id.clone(), reason),
            )
            .await
            .map_err(|e| e.into_js(&mut ctx.borrow_mut()))?;
        }
    }
    Ok(JsValue::undefined())
}

fn wrap(task: &Task, item: ApprovalInfo, ctx: &mut Context) -> JsResult<JsValue> {
    match task {
        Task::Local(record) => access::task(ctx, record, "view")?,
        Task::ById(owner, _, authority) => {
            if !access::policy(ctx).agent_action(authority, owner, "view") {
                access::denied(ctx)?
            }
        }
    }
    let status = FunctionObjectBuilder::new(
        ctx.realm(),
        NativeFunction::from_fn_ptr(|this, _, ctx| {
            let h = handle(this)?;
            match &h.task {
                Task::Local(record) => {
                    access::task(ctx, record, "view")?;
                    let item = record.approval(&h.id).ok_or_else(missing_approval)?;
                    Ok(js_string!(item.status.get()).into())
                }
                Task::ById(owner, id, ..) => {
                    let Reply::Field(data) = worker::request(
                        ctx,
                        owner,
                        WorkerCommand::ApprovalStatus(id.clone(), h.id.clone()),
                    )?
                    else {
                        unreachable!()
                    };
                    field_value(data.as_ref(), ctx)
                }
            }
        }),
    )
    .build();
    let event = &item.event;
    let id = event.data["approvalId"]
        .as_str()
        .ok_or_else(missing_approval)?;
    let obj = ObjectInitializer::with_native_data(
        Handle {
            task: task.clone(),
            id: id.into(),
        },
        ctx,
    )
    .accessor(
        js_string!("status"),
        Some(status),
        None,
        Attribute::ENUMERABLE,
    )
    .function(
        NativeFunction::from_async_fn(async |this, _, ctx| decide(this, None, ctx).await),
        js_string!("approve"),
        0,
    )
    .function(
        NativeFunction::from_async_fn(async |this, args, ctx| {
            let reason = args
                .get_or_undefined(0)
                .as_string()
                .and_then(|s| s.to_std_string().ok())
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| invalid("expected a rejection reason"))?;
            decide(this, Some(reason), ctx).await
        }),
        js_string!("reject"),
        1,
    )
    .build();
    for (name, key) in [
        ("id", "approvalId"),
        ("callId", "callId"),
        ("tool", "name"),
        ("expiresAt", "expiresAt"),
    ] {
        let value = JsValue::from_json(&event.data[key], ctx)?;
        crate::bindings::freeze(&value, ctx)?;
        obj.create_data_property_or_throw(js_string!(name), value, ctx)?;
    }
    let details = if event.data["sensitive"] == true {
        item.private.as_deref().filter(|_| match task {
            Task::Local(record) => access::can_task(ctx, record, "approve"),
            Task::ById(owner, _, authority) => {
                access::policy(ctx).agent_action(authority, owner, "approve")
            }
        })
    } else {
        Some(&event.data)
    };
    if let Some(details) = details {
        for key in ["arguments", "reason"] {
            let value = JsValue::from_json(&details[key], ctx)?;
            crate::bindings::freeze(&value, ctx)?;
            obj.create_data_property_or_throw(js_string!(key), value, ctx)?;
        }
    }
    obj.create_data_property_or_throw(
        js_string!("taskId"),
        js_string!(event.meta.task_id.as_str()),
        ctx,
    )?;
    obj.create_data_property_or_throw(js_string!("createdAt"), event.meta.timestamp as f64, ctx)?;
    obj.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(obj.into())
}

fn owner(this: &JsValue) -> JsResult<Task> {
    this.as_object()
        .and_then(|o| o.downcast_ref::<Approvals>().map(|a| a.0.clone()))
        .ok_or_else(|| invalid("expected approvals"))
}

fn items(task: &Task, id: Option<String>, ctx: &mut Context) -> JsResult<Vec<ApprovalInfo>> {
    match task {
        Task::Local(record) => {
            access::task(ctx, record, "view")?;
            Ok(record.approval_info(access::policy(ctx), id.as_deref()))
        }
        Task::ById(owner, task, ..) => {
            let Reply::Approvals(items) =
                worker::request(ctx, owner, WorkerCommand::Approvals(task.clone(), id))?
            else {
                unreachable!()
            };
            Ok(items)
        }
    }
}

pub(super) fn collection(task: Task, ctx: &mut Context) -> JsResult<JsObject> {
    let get = NativeFunction::from_fn_ptr(|this, args, ctx| {
        let task = owner(this)?;
        let id = args
            .get_or_undefined(0)
            .as_string()
            .and_then(|s| s.to_std_string().ok())
            .ok_or_else(|| invalid("expected approval ID"))?;
        let item = items(&task, Some(id), ctx)?
            .pop()
            .ok_or_else(missing_approval)?;
        wrap(&task, item, ctx)
    });
    let find = NativeFunction::from_fn_ptr(|this, args, ctx| {
        let task = owner(this)?;
        let items = items(&task, None, ctx)?;
        crate::bindings::agent::filtered(
            args,
            items,
            |item, ctx| wrap(&task, item, ctx).map(Some),
            ctx,
        )
    });
    let obj = ObjectInitializer::with_native_data(Approvals(task), ctx)
        .function(get, js_string!("get"), 1)
        .function(find, js_string!("find"), 1)
        .build();
    obj.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(obj)
}
