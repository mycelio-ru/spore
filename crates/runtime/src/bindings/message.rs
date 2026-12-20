pub(super) mod block;
use super::{bytes::Bytes, image};
use crate::{Field, Fields, Message};
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsResult, JsValue, NativeFunction, class::Class,
    js_string, object::ObjectInitializer, property::Attribute,
};
use boa_gc::{Finalize, Trace};
use std::sync::Arc;

#[derive(Trace, Finalize, JsData)]
struct Builder {
    // Field storage contains only native Rust resources.
    #[unsafe_ignore_trace]
    fields: Arc<Fields>,
}

#[derive(Trace, Finalize, JsData)]
struct Envelope {
    // Field storage contains only native Rust resources.
    #[unsafe_ignore_trace]
    fields: Arc<Fields>,
}

fn field_name(args: &[JsValue]) -> JsResult<Vec<u16>> {
    args.get_or_undefined(0)
        .as_string()
        .map(|name| name.to_vec())
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("expected a string field name")
                .into()
        })
}

fn get_field(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = field_name(args)?;
    let object = this.as_object().ok_or_else(invalid_message)?;
    let message = object
        .downcast_ref::<Envelope>()
        .ok_or_else(invalid_message)?;
    match message.fields.get(&name) {
        None => Ok(JsValue::undefined()),
        Some(Field::Bytes(bytes)) => Ok(Bytes::from_data(Bytes(bytes.clone()), ctx)?.into()),
        Some(Field::Block(block)) => Ok(block::wrap(block.clone(), ctx)),
        Some(Field::Image(frame)) => image::wrap(frame.clone(), ctx),
    }
}

fn set_field(this: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let name = field_name(args)?;
    let value = args.get_or_undefined(1);
    let field = if let Some(frame) = image::snapshot(value) {
        Field::Image(frame)
    } else if let Some(block) = block::snapshot(value) {
        Field::Block(block)
    } else {
        Field::Bytes(
            Bytes::from_value(value)
                .map_err(|_| {
                    JsNativeError::typ()
                        .with_message("expected a Bytes, Image or stream block field")
                })?
                .0
                .clone(),
        )
    };
    let object = this.as_object().ok_or_else(invalid_builder)?;
    let mut builder = object
        .downcast_mut::<Builder>()
        .ok_or_else(invalid_builder)?;
    Arc::make_mut(&mut builder.fields).insert(name, field);
    Ok(this.clone())
}

fn invalid_message() -> JsNativeError {
    JsNativeError::typ().with_message("expected a Message")
}

pub(super) fn snapshot(value: &JsValue) -> JsResult<Message> {
    let object = value.as_object().ok_or_else(invalid_message)?;
    let envelope = object
        .downcast_ref::<Envelope>()
        .ok_or_else(invalid_message)?;
    Ok(envelope.fields.clone())
}

pub(crate) struct HoldsStreamBlocks;

pub(super) fn received(fields: Message, ctx: &mut Context) -> JsValue {
    if ctx.get_data::<HoldsStreamBlocks>().is_none()
        && fields
            .values()
            .any(|field| matches!(field, Field::Block(_)))
    {
        ctx.insert_data(HoldsStreamBlocks);
    }
    ObjectInitializer::with_native_data(Envelope { fields }, ctx)
        .function(
            NativeFunction::from_fn_ptr(get_field),
            js_string!("getField"),
            1,
        )
        .build()
        .into()
}

fn builder(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let build = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let object = this.as_object().ok_or_else(invalid_builder)?;
        let builder = object
            .downcast_ref::<Builder>()
            .ok_or_else(invalid_builder)?;
        Ok(received(builder.fields.clone(), ctx))
    });
    Ok(ObjectInitializer::with_native_data(
        Builder {
            fields: Arc::default(),
        },
        ctx,
    )
    .function(
        NativeFunction::from_fn_ptr(set_field),
        js_string!("setField"),
        2,
    )
    .function(build, js_string!("build"), 0)
    .build()
    .into())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_fields_keep_their_resources_after_builder_reuse() -> JsResult<()> {
        use boa_engine::Source;
        let ctx = &mut Context::default();
        register(ctx)?;
        ctx.register_global_class::<Bytes>()?;
        ctx.register_global_class::<crate::bindings::codec::Codec>()?;
        let frame = Arc::new(::image::Image::from_rgb8(1, 1, vec![1, 2, 3]).unwrap());
        ctx.register_global_class::<image::Frame>()?;
        let wrapped = image::wrap(frame.clone(), ctx)?;
        ctx.register_global_property(js_string!("frame"), wrapped, Attribute::empty())?;
        ctx.eval(Source::from_bytes(r#"
            const metadata = Codec.marshal({id: 7});
            const empty = Bytes.copyFrom(new Uint8Array());
            const builder = Message.builder().setField("metadata", metadata).setField("frame", frame);
            const first = builder.build();
            const second = builder.setField("metadata", empty).setField("__proto__", empty).build();
            if (Codec.unmarshal(first.getField("metadata")).id !== 7 ||
                second.getField("metadata").byteLength !== 0 ||
                first.getField("__proto__") !== undefined || !(second.getField("__proto__") instanceof Bytes))
                throw Error("builder changed a built message");
            for (const [key, value] of [[0, metadata], ["metadata", {}], ["metadata", new Uint8Array()]]) {
                try { builder.setField(key, value); throw Error("accepted invalid field"); }
                catch (e) { if (!(e instanceof TypeError)) throw e; }
            }
            if (builder.build().getField("metadata").byteLength !== 0) throw Error("failed set changed field");
        "#))?;
        let original = Bytes::from_value(&ctx.eval(Source::from_bytes("metadata"))?)?;
        let field =
            Bytes::from_value(&ctx.eval(Source::from_bytes("first.getField('metadata')"))?)?;
        assert_eq!(original.as_slice().as_ptr(), field.as_slice().as_ptr());
        let local = ctx.eval(Source::from_bytes("second.getField('frame')"))?;
        assert!(Arc::ptr_eq(&frame, &image::snapshot(&local).unwrap()));
        Ok(())
    }
}
