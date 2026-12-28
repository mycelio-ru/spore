use super::bytes::Bytes;
use crate::http::{Reply, ReplyBody};
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsValue, NativeFunction, Source,
    class::{Class, ClassBuilder},
    js_string,
    object::builtins::JsUint8Array,
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use spore_http::websocket::{Message, Session, Upgrade};
use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};
use tokio::sync::{oneshot, watch};

pub(crate) struct Pending {
    pub upgrade: Upgrade,
    pub reply: Rc<RefCell<Option<oneshot::Sender<Reply>>>>,
    pub stop: watch::Sender<bool>,
}

struct Lifetime(watch::Sender<()>);

pub(super) fn owner(ctx: &mut Context) -> watch::Receiver<()> {
    if let Some(owner) = ctx.get_data::<Lifetime>() {
        return owner.0.subscribe();
    }
    let (owner, rx) = watch::channel(());
    ctx.insert_data(Lifetime(owner));
    rx
}

pub(crate) fn finish(ctx: &mut Context) {
    ctx.remove_data::<Lifetime>();
    ctx.remove_data::<Pending>();
}

fn error(e: impl std::fmt::Display) -> JsNativeError {
    JsNativeError::error().with_message(e.to_string())
}

pub(super) fn attach_upgrade(request: &JsObject, ctx: &mut Context) -> JsResult<()> {
    let wrapper = ctx
        .eval(Source::from_bytes(
            r#"(accept => async callback => {
        if (typeof callback !== "function") throw new TypeError("expected WebSocket callback");
        const socket = await accept();
        try { await callback(socket); } finally { await socket.close(); }
    })"#,
        ))?
        .as_callable()
        .unwrap();
    let accept = NativeFunction::from_async_fn(async |_, _, ctx| {
        let Pending {
            upgrade,
            reply,
            stop,
        } = *ctx
            .borrow_mut()
            .remove_data::<Pending>()
            .ok_or_else(|| error("WebSocket upgrade already used"))?;
        let mut lifetime = owner(&mut ctx.borrow_mut());
        let (response, session) = upgrade.accept(lifetime.clone());
        reply
            .borrow_mut()
            .take()
            .ok_or_else(|| error("HTTP request finished"))?
            .send(Ok(response.map(|_| ReplyBody::Bytes(Vec::new()))))
            .map_err(|_| error("HTTP request cancelled"))?;
        let session = session.await.map_err(error)?;
        let socket = Socket::wrap(session.clone(), &mut ctx.borrow_mut())?;
        tokio::spawn(async move {
            tokio::select! {
                _ = lifetime.changed() => {}
                _ = async {
                    let _ = session.finished().await;
                    // Let the callback observe EOF or rejection before cancelling unrelated pending JS work.
                    tokio::time::sleep(Duration::from_secs(1)).await;
                } => {stop.send_replace(true);}
            }
        });
        Ok(socket)
    })
    .to_js_function(ctx.realm());
    let function = wrapper.call(&JsValue::undefined(), &[accept.into()], ctx)?;
    request.create_data_property_or_throw(js_string!("upgradeWebSocket"), function, ctx)?;
    Ok(())
}

#[derive(Trace, Finalize, JsData)]
pub(crate) struct Socket(#[unsafe_ignore_trace] Arc<Session>);

impl Socket {
    pub(super) fn wrap(session: Arc<Session>, ctx: &mut Context) -> JsResult<JsValue> {
        Ok(Self::from_data(Self(session), ctx)?.into())
    }
    fn session(this: &JsValue) -> JsResult<Arc<Session>> {
        this.as_object()
            .and_then(|o| o.downcast_ref::<Self>().map(|s| s.0.clone()))
            .ok_or_else(|| {
                JsNativeError::typ()
                    .with_message("expected WebSocket session")
                    .into()
            })
    }
}

impl Class for Socket {
    const NAME: &'static str = "WebSocketSession";
    const ATTRIBUTES: Attribute = Attribute::empty();

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class
            .method(
                js_string!("send"),
                1,
                NativeFunction::from_async_fn(async |this, args, ctx| {
                    let session = Self::session(this)?;
                    let slot = session.reserve().await.map_err(error)?;
                    let value = args.get_or_undefined(0);
                    let msg = if let Some(s) = value.as_string() {
                        slot.check_size(s.len()).map_err(error)?;
                        Message::Text(s.to_std_string().map_err(error)?.into())
                    } else if let Ok(bytes) = Bytes::from_value(value) {
                        slot.check_size(bytes.as_slice().len()).map_err(error)?;
                        Message::Binary(bytes.as_slice().to_vec().into())
                    } else {
                        let obj = value.as_object().ok_or_else(|| {
                            JsNativeError::typ()
                                .with_message("expected string, Bytes or Uint8Array")
                        })?;
                        let view = JsUint8Array::from_object(obj)?;
                        slot.check_size(view.length(&mut ctx.borrow_mut())?)
                            .map_err(error)?;
                        Message::Binary(
                            crate::bindings::bytes::copy(view, &mut ctx.borrow_mut())?.into(),
                        )
                    };
                    slot.send(msg).await.map_err(error)?;
                    Ok(JsValue::undefined())
                }),
            )
            .method(
                js_string!("recv"),
                0,
                NativeFunction::from_async_fn(async |this, _, ctx| {
                    Ok(match Self::session(this)?.recv().await.map_err(error)? {
                        Some(Message::Text(s)) => js_string!(s.as_str()).into(),
                        Some(Message::Binary(data)) => {
                            Bytes::from_data(Bytes::from(data.to_vec()), &mut ctx.borrow_mut())?
                                .into()
                        }
                        None => JsValue::null(),
                        _ => unreachable!("session returns application messages"),
                    })
                }),
            )
            .method(
                js_string!("close"),
                0,
                NativeFunction::from_async_fn(async |this, _, _| {
                    Self::session(this)?.close().await.map_err(error)?;
                    Ok(JsValue::undefined())
                }),
            );
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ()
            .with_message("use upgradeWebSocket or connectWebSocket")
            .into())
    }
}
