use super::{access, bytes::Bytes, image, message, tensor};
use crate::signal_graph::{Signals, StreamReader};
use crate::{ChannelHandle, ChannelSender, channels::with_channel, instance::InstanceId};
use boa_engine::JsData;
use boa_engine::class::Class;
use boa_engine::{
    Context, JsArgs, JsBigInt, JsError, JsNativeError, JsResult, JsValue, NativeFunction,
    js_string,
    object::{ObjectInitializer, builtins::JsPromise},
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use channel::{Operation, WaitError};
use signal_processor_abi::*;
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) type Registry = Arc<BTreeMap<String, ChannelHandle>>;

pub(crate) struct ChannelAccess {
    pub id: InstanceId,
    pub channels: Registry,
}

impl Drop for ChannelAccess {
    fn drop(&mut self) {
        for channel in self.channels.values() {
            with_channel!(channel, |ch| ch.channel.cancel(&self.id));
        }
    }
}

impl ChannelAccess {
    fn get(ctx: &Context) -> &Self {
        ctx.get_data::<Self>().expect("registered channel access")
    }
}

fn handle<'a>(channels: &'a Registry, this: &JsValue) -> JsResult<(&'a String, &'a ChannelHandle)> {
    this.as_object()
        .and_then(|object| {
            let id = object.downcast_ref::<String>()?;
            channels.get_key_value(&*id)
        })
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("expected a Channel")
                .into()
        })
}

fn promise<T: 'static>(
    op: JsResult<Operation<T>>,
    id: &str,
    kind: &'static str,
    action: &'static str,
    ctx: &mut Context,
    value: fn(T, &mut Context) -> JsResult<JsValue>,
) -> JsResult<JsValue> {
    let result = match op {
        Ok(Operation::Ready(result)) => value(result, ctx),
        Ok(Operation::Closed) => Err(closed_error(id, kind, action, None, ctx)),
        Err(error) => Err(error),
        Ok(Operation::Pending(wait)) => {
            let id = id.to_owned();
            return Ok(JsPromise::from_async_fn(
                async move |ctx| {
                    let result = wait.await;
                    let ctx = &mut ctx.borrow_mut();
                    match result {
                        Ok(item) => value(item, ctx),
                        Err(WaitError::Closed) => Err(closed_error(&id, kind, action, None, ctx)),
                        Err(WaitError::Cancelled) => Err(JsNativeError::error()
                            .with_message("channel operation cancelled")
                            .into()),
                    }
                },
                ctx,
            )
            .into());
        }
    };
    Ok(JsPromise::from_result(result, ctx)?.into())
}

fn receive<T: 'static>(
    ch: &ChannelSender<T>,
    id: &str,
    kind: &'static str,
    owner: InstanceId,
    immediate: bool,
    ctx: &mut Context,
    wrap: fn(T, &mut Context) -> JsResult<JsValue>,
) -> JsResult<JsValue> {
    let reader = ch.reader().ok_or_else(|| {
        JsNativeError::typ()
            .with_message(format!("channel '{id}': read reserved for pipe"))
            .into()
    });
    if immediate {
        match reader?.try_recv() {
            Ok(Some(item)) => wrap(item, ctx),
            Ok(None) => Ok(JsValue::undefined()),
            Err(_) => Err(closed_error(id, kind, "tryRecv", None, ctx)),
        }
    } else {
        promise(reader.map(|ch| ch.recv(owner)), id, kind, "recv", ctx, wrap)
    }
}

fn read(this: &JsValue, immediate: bool, ctx: &mut Context) -> JsResult<JsValue> {
    let access = ChannelAccess::get(ctx);
    let owner = access.id;
    let channels = access.channels.clone();
    let (id, handle) = handle(&channels, this)?;
    if let Err(error) = access::enforce(ctx, "channel", id, "recv") {
        if immediate {
            return Err(error);
        }
        return Ok(JsPromise::reject(error, ctx)?.into());
    }
    let kind = handle.kind().as_str();
    match handle {
        ChannelHandle::Message(ch) => receive(ch, id, kind, owner, immediate, ctx, |v, ctx| {
            Ok(message::received(v, ctx))
        }),
        ChannelHandle::Image(ch) => receive(ch, id, kind, owner, immediate, ctx, image::wrap),
        ChannelHandle::Tensor(ch) => receive(ch, id, kind, owner, immediate, ctx, |v, ctx| {
            tensor::wrap(Ok(v), ctx)
        }),
        ChannelHandle::Bytes(ch) => receive(ch, id, kind, owner, immediate, ctx, |v, ctx| {
            Ok(Bytes::from_data(Bytes(v), ctx)?.into())
        }),
    }
}

#[derive(Clone, Trace, Finalize, JsData)]
struct StreamHandle {
    #[unsafe_ignore_trace]
    reader: StreamReader,
    id: String,
    pipe_source: bool,
}
fn stream_handle(t: &JsValue) -> Option<StreamHandle> {
    t.as_object()?
        .downcast_ref::<StreamHandle>()
        .map(|h| h.clone())
}
pub(super) fn generation_target(
    value: &JsValue,
    ctx: &mut Context,
) -> JsResult<(String, InstanceId, ChannelSender)> {
    let access = ctx
        .get_data::<ChannelAccess>()
        .ok_or_else(|| JsNativeError::typ().with_message("channel capability required"))?;
    let owner = access.id;
    let channels = access.channels.clone();
    let (id, handle) = handle(&channels, value)?;
    access::enforce(ctx, "channel", id, "send")?;
    let ChannelHandle::Message(sender) = handle else {
        return Err(JsNativeError::typ()
            .with_message("expected message channel")
            .into());
    };
    if !sender.channel.is_blocking() {
        return Err(JsNativeError::typ()
            .with_message("generation requires block policy")
            .into());
    }
    Ok((id.clone(), owner, sender.clone()))
}

pub(super) fn closed_error(
    id: &str,
    kind: &str,
    op: &str,
    generation: Option<u64>,
    ctx: &mut Context,
) -> JsError {
    let action = if op == "send" {
        "write to"
    } else {
        "read from"
    };
    let mut error = crate::errors::SporeError::new(
        "ChannelClosedError",
        "CHANNEL_CLOSED",
        "channel",
        format!("Cannot {action} closed channel '{id}' ({kind})"),
    );
    error.details = serde_json::json!({"channelId": id, "channelType": kind, "operation": op});
    error.with_fields(
        ctx,
        [
            ("channelId", js_string!(id).into()),
            ("channelType", js_string!(kind).into()),
            ("operation", js_string!(op).into()),
            (
                "generation",
                generation.map_or_else(JsValue::undefined, |n| JsBigInt::from(n).into()),
            ),
        ],
    )
}

impl StreamHandle {
    fn error(&self, code: u32, op: &str, ctx: &mut Context) -> JsError {
        let reason = match code {
            SPORE_CANCELLED => "cancelled",
            SPORE_EOF => {
                return closed_error(&self.id, "signal", op, self.reader.generation(), ctx);
            }
            SPORE_INCOMPATIBLE_FORMAT => "incompatible stream block",
            _ => "failed",
        };
        JsNativeError::error()
            .with_message(format!("stream channel '{}': {reason}", self.id))
            .into()
    }
    fn check(&self) -> JsResult<()> {
        if self.pipe_source {
            return Err(JsNativeError::typ()
                .with_message(format!("channel '{}': read reserved for pipe", self.id))
                .into());
        }
        Ok(())
    }
}

fn send(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if let Some(h) = stream_handle(this) {
        if let Err(error) = access::enforce(ctx, "channel", &h.id, "send") {
            return Ok(JsPromise::reject(error, ctx)?.into());
        }
        let block = message::block::snapshot(args.get_or_undefined(0));
        return Ok(JsPromise::from_async_fn(
            async move |ctx| {
                let block = block
                    .ok_or_else(|| JsNativeError::typ().with_message("expected a stream block"))?;
                h.reader
                    .send(block)
                    .await
                    .map_err(|c| h.error(c, "send", &mut ctx.borrow_mut()))?;
                Ok(JsValue::undefined())
            },
            ctx,
        )
        .into());
    }
    let access = ChannelAccess::get(ctx);
    let channels = access.channels.clone();
    let (id, handle) = handle(&channels, this)?;
    let owner = access.id;
    if let Err(error) = access::enforce(ctx, "channel", id, "send") {
        return Ok(JsPromise::reject(error, ctx)?.into());
    }
    let v = args.get_or_undefined(0);
    let op = match handle {
        ChannelHandle::Message(ch) => message::snapshot(v).map(|v| ch.send(owner, v)),
        ChannelHandle::Image(ch) => image::snapshot(v)
            .map(|v| ch.send(owner, v))
            .ok_or_else(|| JsNativeError::typ().with_message("expected Image").into()),
        ChannelHandle::Bytes(ch) => Bytes::from_value(v).map(|v| ch.send(owner, v.0.clone())),
        ChannelHandle::Tensor(ch) => tensor::native(v).map(|v| ch.send(owner, v)),
    };
    promise(op, id, handle.kind().as_str(), "send", ctx, |(), _| {
        Ok(JsValue::undefined())
    })
}

fn recv(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if let Some(h) = stream_handle(this) {
        return Ok(JsPromise::from_async_fn(
            async move |ctx| {
                access::enforce(&mut ctx.borrow_mut(), "channel", &h.id, "recv")?;
                h.check()?;
                match h.reader.recv().await {
                    Ok(block) => Ok(message::block::wrap(block, &mut ctx.borrow_mut())),
                    Err(c) => Err(h.error(c, "recv", &mut ctx.borrow_mut())),
                }
            },
            ctx,
        )
        .into());
    }
    read(this, false, ctx)
}

fn try_recv(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if let Some(h) = stream_handle(this) {
        access::enforce(ctx, "channel", &h.id, "recv")?;
        h.check()?;
        return match h.reader.try_recv() {
            Ok(Some(block)) => Ok(message::block::wrap(block, ctx)),
            Ok(None) => Ok(JsValue::undefined()),
            Err(c) => Err(h.error(c, "tryRecv", ctx)),
        };
    }
    read(this, true, ctx)
}

fn close(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if let Some(h) = stream_handle(this) {
        return Err(JsNativeError::typ()
            .with_message(format!("channel '{}': close managed by signal graph", h.id))
            .into());
    }
    let channels = ChannelAccess::get(ctx).channels.clone();
    let (id, handle) = handle(&channels, this)?;
    access::enforce(ctx, "channel", id, "manage")?;
    with_channel!(handle, |ch| ch.close())
        .map_err(|e| JsNativeError::typ().with_message(format!("channel '{id}': {e}")))?;
    Ok(JsValue::undefined())
}

fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = args
        .get_or_undefined(0)
        .as_string()
        .ok_or_else(|| JsNativeError::typ().with_message("expected a channel ID string"))?
        .to_std_string()
        .map_err(|_| JsNativeError::typ().with_message("invalid channel ID"))?;
    if !access::visible(ctx, "channel", &id) {
        return Err(JsNativeError::reference()
            .with_message(format!("unknown channel '{id}'"))
            .into());
    }
    let stream = ctx
        .get_data::<Arc<Signals>>()
        .and_then(|s| s.published_slot(&id))
        .map(|s| StreamHandle {
            reader: s.open(),
            id: id.clone(),
            pipe_source: s.pipe_source,
        });
    let (kind, can_close) = if stream.is_some() {
        ("signal", false)
    } else {
        let handle = ChannelAccess::get(ctx).channels.get(&id).ok_or_else(|| {
            JsNativeError::reference().with_message(format!("unknown channel '{id}'"))
        })?;
        (
            handle.kind().as_str(),
            with_channel!(handle, |ch| ch.can_close())
                && access::policy(ctx).permitted("channel", &id, "manage"),
        )
    };
    let mut object = if let Some(h) = stream {
        ObjectInitializer::with_native_data(h, ctx)
    } else {
        ObjectInitializer::with_native_data(id, ctx)
    };
    Ok(object
        .property(js_string!("type"), js_string!(kind), Attribute::ENUMERABLE)
        .property(js_string!("canClose"), can_close, Attribute::ENUMERABLE)
        .function(NativeFunction::from_fn_ptr(close), js_string!("close"), 0)
        .function(NativeFunction::from_fn_ptr(send), js_string!("send"), 1)
        .function(NativeFunction::from_fn_ptr(recv), js_string!("recv"), 0)
        .function(
            NativeFunction::from_fn_ptr(try_recv),
            js_string!("tryRecv"),
            0,
        )
        .build()
        .into())
}

pub(super) fn register(ctx: &mut Context, access: ChannelAccess) -> JsResult<()> {
    ctx.insert_data(access);
    let channel = ObjectInitializer::new(ctx)
        .function(NativeFunction::from_fn_ptr(get), js_string!("get"), 1)
        .build();
    ctx.register_global_property(js_string!("Channel"), channel, Attribute::empty())
}
