use super::image;
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction,
    js_string, object::ObjectInitializer, property::Attribute, value::JsVariant,
};
use boa_gc::{Finalize, Trace};
use channel::Message;

#[derive(Trace, Finalize, JsData)]
struct Builder(JsValue);

#[derive(Trace, Finalize, JsData)]
struct Data(JsValue);

fn data(this: &JsValue) -> JsResult<JsValue> {
    this.as_object()
        .and_then(|o| o.downcast_ref::<Data>().map(|d| d.0.clone()))
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("expected a Message")
                .into()
        })
}

/// Snapshot the native payload before registering a writer, including a blocked writer.
pub(super) fn snapshot(value: &JsValue) -> JsResult<Message> {
    let payload = data(value)?;
    if let Some(frame) = image::snapshot(&payload) {
        return Ok(Message::Image(frame));
    }
    Ok(match payload.variant() {
        JsVariant::Undefined => Message::Undefined,
        JsVariant::Null => Message::Null,
        JsVariant::Boolean(b) => Message::Bool(b),
        JsVariant::Integer32(i) => Message::Number(i.into()),
        JsVariant::Float64(f) => Message::Number(f),
        JsVariant::String(s) => Message::String(s.to_vec()),
        other => {
            return Err(JsNativeError::typ()
                .with_message(format!("unsupported message data: {}", other.type_of()))
                .into());
        }
    })
}

pub(super) fn received(message: Message, ctx: &mut Context) -> JsValue {
    let value = match message {
        Message::Undefined => JsValue::undefined(),
        Message::Null => JsValue::null(),
        Message::Bool(b) => b.into(),
        Message::Number(f) => f.into(),
        Message::String(s) => JsString::from(s.as_slice()).into(),
        Message::Image(frame) => image::wrap(frame, ctx),
    };
    wrap(value, ctx).into()
}

fn wrap(value: JsValue, ctx: &mut Context) -> JsObject {
    ObjectInitializer::with_native_data(Data(value), ctx)
        .function(
            NativeFunction::from_fn_ptr(|this, _, _| data(this)),
            js_string!("getData"),
            0,
        )
        .build()
}

fn builder(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let set = NativeFunction::from_fn_ptr(|this, args, _| {
        let object = this.as_object().ok_or_else(invalid_builder)?;
        object
            .downcast_mut::<Builder>()
            .ok_or_else(invalid_builder)?
            .0 = args.get_or_undefined(0).clone();
        Ok(this.clone())
    });
    let build = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let object = this.as_object().ok_or_else(invalid_builder)?;
        let value = object
            .downcast_ref::<Builder>()
            .ok_or_else(invalid_builder)?
            .0
            .clone();
        Ok(wrap(value, ctx).into())
    });
    Ok(
        ObjectInitializer::with_native_data(Builder(JsValue::undefined()), ctx)
            .function(set, js_string!("setData"), 1)
            .function(build, js_string!("build"), 0)
            .build()
            .into(),
    )
}

fn invalid_builder() -> JsNativeError {
    JsNativeError::typ().with_message("expected a Message builder")
}

pub(super) fn register(ctx: &mut Context) -> JsResult<()> {
    let message = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_fn_ptr(builder),
            js_string!("builder"),
            0,
        )
        .build();
    ctx.register_global_property(js_string!("Message"), message, Attribute::empty())
}
