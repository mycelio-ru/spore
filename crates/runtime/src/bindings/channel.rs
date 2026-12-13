use super::message;
use crate::instance::InstanceId;
use boa_engine::{
    Context, JsArgs, JsNativeError, JsResult, JsValue, NativeFunction, js_string,
    object::{ObjectInitializer, builtins::JsPromise},
    property::Attribute,
};
use channel::{Channel, Operation};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

pub(crate) type Registry = Rc<BTreeMap<String, Rc<RefCell<Channel<InstanceId>>>>>;

pub(crate) struct ChannelAccess {
    pub id: InstanceId,
    pub channels: Registry,
}

impl Drop for ChannelAccess {
    fn drop(&mut self) {
        for channel in self.channels.values() {
            channel.borrow_mut().cancel(&self.id);
        }
    }
}

impl ChannelAccess {
    fn get(ctx: &Context) -> &Self {
        ctx.get_data::<Self>().expect("registered channel access")
    }

    fn handle(&self, this: &JsValue) -> JsResult<&RefCell<Channel<InstanceId>>> {
        this.as_object()
            .and_then(|o| {
                let id = o.downcast_ref::<String>()?;
                self.channels.get(&*id).map(Rc::as_ref)
            })
            .ok_or_else(|| {
                JsNativeError::typ()
                    .with_message("expected a Channel")
                    .into()
            })
    }
}

pub(crate) fn promise<T: 'static>(
    op: JsResult<Operation<T>>,
    ctx: &mut Context,
    value: fn(T, &mut Context) -> JsValue,
) -> JsResult<JsValue> {
    let result = match op {
        Ok(Operation::Ready(result)) => Ok(value(result, ctx)),
        Err(error) => Err(error),
        Ok(Operation::Pending(wait)) => {
            return Ok(JsPromise::from_async_fn(
                async move |ctx| {
                    let result = wait.await.map_err(|_| {
                        JsNativeError::error().with_message("channel operation cancelled")
                    })?;
                    Ok(value(result, &mut ctx.borrow_mut()))
                },
                ctx,
            )
            .into());
        }
    };
    Ok(JsPromise::from_result(result, ctx)?.into())
}

fn send(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let op = message::snapshot(args.get_or_undefined(0)).and_then(|message| {
        let access = ChannelAccess::get(ctx);
        Ok(access.handle(this)?.borrow_mut().send(access.id, message))
    });
    promise(op, ctx, |(), _| JsValue::undefined())
}

fn recv(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let access = ChannelAccess::get(ctx);
    let op = access
        .handle(this)
        .map(|ch| ch.borrow_mut().recv(access.id));
    promise(op, ctx, message::received)
}

fn try_recv(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let msg = ChannelAccess::get(ctx)
        .handle(this)?
        .borrow_mut()
        .try_recv();
    Ok(msg.map_or_else(JsValue::undefined, |msg| message::received(msg, ctx)))
}

fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = args
        .get_or_undefined(0)
        .as_string()
        .ok_or_else(|| JsNativeError::typ().with_message("expected a channel ID string"))?
        .to_std_string()
        .map_err(|_| JsNativeError::typ().with_message("invalid channel ID"))?;
    if !ChannelAccess::get(ctx).channels.contains_key(&id) {
        return Err(JsNativeError::reference()
            .with_message(format!("unknown channel '{id}'"))
            .into());
    }
    Ok(ObjectInitializer::with_native_data(id, ctx)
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
