use super::{access, agent::filtered, message, task::Task};
use crate::{Field, agents::events::Subscription};
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsSymbol, JsValue, NativeFunction,
    class::{Class, ClassBuilder},
    js_string,
    object::{IntegrityLevel, ObjectInitializer},
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use std::{rc::Rc, sync::Arc};
use tokio::sync::{Mutex, watch};

fn invalid(text: &'static str) -> boa_engine::JsError {
    JsNativeError::typ().with_message(text).into()
}

fn missing() -> boa_engine::JsError {
    JsNativeError::reference()
        .with_message("unknown journal position or message")
        .into()
}

pub(crate) fn freeze(value: &JsValue, ctx: &mut Context) -> JsResult<()> {
    if let Some(obj) = value.as_object() {
        for key in obj.own_property_keys(ctx)? {
            let child = obj.get(key, ctx)?;
            freeze(&child, ctx)?;
        }
        obj.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    }
    Ok(())
}

#[derive(Trace, Finalize, JsData)]
pub(super) struct Event(#[unsafe_ignore_trace] Arc<agent::Event>);

fn wrap(event: Arc<agent::Event>, ctx: &mut Context) -> JsResult<JsValue> {
    let obj = Event::from_data(Event(event.clone()), ctx)?;
    let meta = &event.meta;
    for (name, value) in [
        ("id", &meta.id),
        ("type", &meta.kind),
        ("agentId", &meta.agent_id),
        ("contextId", &meta.context_id),
        ("taskId", &meta.task_id),
    ] {
        obj.create_data_property_or_throw(js_string!(name), js_string!(value.as_str()), ctx)?;
    }
    obj.create_data_property_or_throw(js_string!("timestamp"), meta.timestamp as f64, ctx)?;
    let data = JsValue::from_json(&event.data, ctx)?;
    freeze(&data, ctx)?;
    obj.create_data_property_or_throw(js_string!("data"), data, ctx)?;
    obj.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(obj.into())
}

fn to_message(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let event = this
        .as_object()
        .and_then(|o| o.downcast_ref::<Event>().map(|e| e.0.clone()))
        .ok_or_else(|| invalid("expected Event"))?;
    let mut fields = crate::Fields::new();
    for (name, bytes) in [
        ("meta", serde_json::to_vec(&event.meta)),
        ("data", serde_json::to_vec(&event.data)),
    ] {
        fields.insert(
            name.encode_utf16().collect(),
            Field::Bytes(Arc::new(bytes.map_err(|_| invalid("invalid event"))?)),
        );
    }
    for (name, bytes) in &event.attachments {
        fields.insert(name.encode_utf16().collect(), Field::Bytes(bytes.clone()));
    }
    Ok(message::received(Arc::new(fields), ctx))
}

pub(super) struct ChannelConversion;
impl Class for Event {
    const NAME: &'static str = "Event";
    const ATTRIBUTES: Attribute = Attribute::empty();
    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        if class.context().get_data::<ChannelConversion>().is_some() {
            class.method(
                js_string!("toMessage"),
                0,
                NativeFunction::from_fn_ptr(to_message),
            );
        }
        Ok(())
    }
    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(invalid("use task.events"))
    }
}

#[derive(Clone, Trace, Finalize, JsData)]
struct History {
    record: Task,
    messages: bool,
    replay: bool,
}

fn history(this: &JsValue, ctx: &mut Context) -> JsResult<History> {
    let h = this
        .as_object()
        .and_then(|o| o.downcast_ref::<History>().map(|h| h.clone()))
        .ok_or_else(|| invalid("expected task history"))?;
    match &h.record {
        Task::Local(record) => access::task(ctx, record, "view")?,
        Task::ById(..) => {}
    }
    Ok(h)
}

fn entry(event: Arc<agent::Event>, messages: bool, ctx: &mut Context) -> JsResult<Option<JsValue>> {
    if !messages {
        return wrap(event, ctx).map(Some);
    }
    if event.meta.kind != "message" {
        return Ok(None);
    }
    let value = JsValue::from_json(&event.data["message"], ctx)?;
    freeze(&value, ctx)?;
    Ok(Some(value))
}

fn find(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let h = history(this, ctx)?;
    let events = match &h.record {
        Task::Local(record) => record.snapshot(),
        Task::ById(owner, task, ..) => {
            super::task::worker::events(owner, task, None, h.messages, ctx)?
        }
    };
    filtered(
        args,
        events,
        |e, ctx| {
            if let Task::ById(owner, _, authority) = &h.record
                && !access::policy(ctx).agent_action(authority, owner, "view")
            {
                access::denied(ctx)?;
            }
            entry(e, h.messages, ctx)
        },
        ctx,
    )
}

fn get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let h = history(this, ctx)?;
    let id = args
        .get_or_undefined(0)
        .as_string()
        .and_then(|s| s.to_std_string().ok())
        .ok_or_else(|| invalid("expected ID string"))?;
    let event_id = if h.messages {
        id.strip_prefix('m').ok_or_else(missing)?
    } else {
        &id
    };
    let event = match &h.record {
        Task::Local(record) => record.position(event_id).and_then(|i| record.at(i)),
        Task::ById(owner, task, ..) => {
            super::task::worker::events(owner, task, Some(event_id.into()), h.messages, ctx)?.pop()
        }
    }
    .ok_or_else(missing)?;
    entry(event, h.messages, ctx)?.ok_or_else(missing)
}

struct Reader {
    record: Task,
    initiator: String,
    cursor: Mutex<Option<Subscription>>,
    stop: watch::Sender<bool>,
}

impl Reader {
    fn check(&self, ctx: &mut Context) -> JsResult<()> {
        match &self.record {
            Task::Local(record) => access::task(ctx, record, "view"),
            Task::ById(owner, _, authority) => {
                if self.initiator != access::policy(ctx).initiator() {
                    return access::denied(ctx);
                }
                if access::policy(ctx).agent_action(authority, owner, "view") {
                    Ok(())
                } else {
                    access::denied(ctx)
                }
            }
        }
    }

    async fn next(
        &self,
        active: Subscription,
        ctx: &std::cell::RefCell<&mut Context>,
    ) -> Result<Option<(Subscription, Arc<agent::Event>)>, crate::errors::SporeError> {
        match &self.record {
            Task::Local(record) => {
                let caller = access::policy(&ctx.borrow()).clone();
                record.next_event(&caller, active).await.map_err(Into::into)
            }
            Task::ById(owner, id, ..) => {
                use crate::agents::requests::{Command, Reply};
                let Reply::Next(next) = super::task::worker::operation(
                    ctx,
                    owner.clone(),
                    Command::Next(id.clone(), active),
                )
                .await?
                else {
                    unreachable!()
                };
                Ok(next)
            }
        }
    }
}

#[derive(Trace, Finalize, JsData)]
struct Cursor(#[unsafe_ignore_trace] Rc<Reader>);

fn reader(this: &JsValue) -> JsResult<Rc<Reader>> {
    this.as_object()
        .and_then(|o| o.downcast_ref::<Cursor>().map(|c| c.0.clone()))
        .ok_or_else(|| invalid("expected subscription"))
}

fn result(value: Option<JsValue>, ctx: &mut Context) -> JsValue {
    ObjectInitializer::new(ctx)
        .property(js_string!("done"), value.is_none(), Attribute::all())
        .property(
            js_string!("value"),
            value.unwrap_or_else(JsValue::undefined),
            Attribute::all(),
        )
        .build()
        .into()
}

fn subscribe(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let h = history(this, ctx)?;
    if h.messages {
        return Err(invalid("expected task.events"));
    }
    let after = match args.get_or_undefined(0) {
        v if v.is_undefined() => None,
        v => {
            let opts = super::tree(v, ctx)?;
            let opts = opts
                .as_object()
                .filter(|o| o.keys().all(|k| k == "after"))
                .ok_or_else(|| invalid("expected {after}"))?;
            opts.get("after")
                .map(|id| {
                    id.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| invalid("expected event ID"))
                })
                .transpose()?
        }
    };
    let subscription = match &h.record {
        Task::Local(record) => record.subscribe(after.as_deref(), h.replay),
        Task::ById(owner, id, ..) => {
            use crate::agents::requests::{Command, Reply};
            let Reply::Subscribed(cursor) = super::task::worker::request(
                ctx,
                owner,
                Command::Subscribe(id.clone(), after, h.replay),
            )?
            else {
                unreachable!()
            };
            cursor
        }
    }
    .ok_or_else(missing)?;
    let cursor = ObjectInitializer::with_native_data(
        Cursor(Rc::new(Reader {
            record: h.record.clone(),
            initiator: access::policy(ctx).initiator().to_owned(),
            cursor: Mutex::new(Some(subscription)),
            stop: watch::channel(false).0,
        })),
        ctx,
    )
    .function(
        NativeFunction::from_fn_ptr(|this, _, _| Ok(this.clone())),
        JsSymbol::async_iterator(),
        0,
    )
    .function(
        NativeFunction::from_async_fn(async |this, _, ctx| {
            let state = reader(this)?;
            state.check(&mut ctx.borrow_mut())?;
            let mut stop = state.stop.subscribe();
            let mut cursor = state.cursor.lock().await;
            let Some(active) = cursor.take() else {
                return Ok(result(None, &mut ctx.borrow_mut()));
            };
            let event = tokio::select! {
                biased;
                _=stop.wait_for(|done|*done)=>Ok(None),
                e=state.next(active, ctx)=>e,
            };
            let mut ctx = ctx.borrow_mut();
            let Some((next, event)) = event.map_err(|e| e.into_js(&mut ctx))? else {
                return Ok(result(None, &mut ctx));
            };
            state.check(&mut ctx)?;
            let value = wrap(event.clone(), &mut ctx)?;
            if matches!(
                event.meta.kind.as_str(),
                "inputRequired" | "approvalRequired"
            ) || event.meta.kind == "status"
                && matches!(
                    event.data["status"].as_str(),
                    Some("paused" | "authRequired")
                )
            {
                return Ok(result(Some(value), &mut ctx));
            }
            *cursor = Some(next);
            Ok(result(Some(value), &mut ctx))
        }),
        js_string!("next"),
        0,
    )
    .function(
        NativeFunction::from_async_fn(async |this, _, ctx| {
            let state = reader(this)?;
            state.check(&mut ctx.borrow_mut())?;
            state.stop.send_replace(true);
            state.cursor.lock().await.take();
            Ok(result(None, &mut ctx.borrow_mut()))
        }),
        js_string!("return"),
        0,
    )
    .build();
    Ok(cursor.into())
}

pub(super) fn install(
    obj: &JsObject,
    record: Task,
    replay: bool,
    ctx: &mut Context,
) -> JsResult<()> {
    for (name, messages) in [("events", false), ("messages", true)] {
        let mut collection = ObjectInitializer::with_native_data(
            History {
                record: record.clone(),
                messages,
                replay,
            },
            ctx,
        );
        collection
            .function(NativeFunction::from_fn_ptr(get), js_string!("get"), 1)
            .function(NativeFunction::from_fn_ptr(find), js_string!("find"), 1);
        if !messages {
            collection
                .function(
                    NativeFunction::from_fn_ptr(subscribe),
                    js_string!("subscribe"),
                    0,
                )
                .function(
                    NativeFunction::from_fn_ptr(subscribe),
                    JsSymbol::async_iterator(),
                    0,
                );
        }
        let collection = collection.build();
        collection.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
        obj.create_data_property_or_throw(js_string!(name), collection, ctx)?;
    }
    Ok(())
}
