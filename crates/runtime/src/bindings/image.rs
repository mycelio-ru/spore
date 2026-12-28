mod letterbox;
mod tensor_conversion;

use crate::executor::fiber;
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsValue, NativeFunction,
    class::{Class, ClassBuilder},
    js_string,
    object::builtins::{AlignedVec, JsArrayBuffer, JsUint8Array},
    property::{Attribute, PropertyDescriptor},
};
use boa_gc::{Finalize, Trace};
use image::Image;
use std::sync::Arc;

#[derive(Trace, Finalize, JsData)]
pub(super) struct Frame(#[unsafe_ignore_trace] Arc<Image>);

pub(crate) fn snapshot(value: &JsValue) -> Option<Arc<Image>> {
    value
        .as_object()?
        .downcast_ref::<Frame>()
        .map(|frame| frame.0.clone())
}

pub(crate) fn wrap(frame: Arc<Image>, ctx: &mut Context) -> JsResult<JsValue> {
    Ok(Frame::from_data(Frame(frame), ctx)?.into())
}

impl Class for Frame {
    const NAME: &'static str = "Image";
    const ATTRIBUTES: Attribute = Attribute::empty();

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class
            .static_method(
                js_string!("decode"),
                1,
                NativeFunction::from_fn_ptr(|_, args, ctx| {
                    let object = args.get_or_undefined(0).as_object().ok_or_else(|| {
                        JsNativeError::typ().with_message("expected JPEG Uint8Array")
                    })?;
                    let bytes =
                        crate::bindings::bytes::copy(JsUint8Array::from_object(object)?, ctx)?;
                    let frame = fiber::blocking(ctx, move || Image::decode_jpeg(&bytes))?
                        .map_err(|e| JsNativeError::error().with_message(e.to_string()))?;
                    wrap(Arc::new(frame), ctx)
                }),
            )
            .static_method(
                js_string!("fromTensor"),
                2,
                NativeFunction::from_fn_ptr(tensor_conversion::from_tensor),
            )
            .method(
                js_string!("toTensor"),
                0,
                NativeFunction::from_fn_ptr(tensor_conversion::to_tensor),
            )
            .method(
                js_string!("toLetterboxTensor"),
                2,
                NativeFunction::from_fn_ptr(letterbox::to_tensor),
            )
            .method(
                js_string!("encode"),
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    if args.get_or_undefined(0).as_string() != Some(js_string!("jpeg")) {
                        return Err(JsNativeError::typ()
                            .with_message("expected jpeg format")
                            .into());
                    }
                    let frame = snapshot(this)
                        .ok_or_else(|| JsNativeError::typ().with_message("expected Image"))?;
                    let bytes = fiber::blocking(ctx, move || {
                        frame
                            .encode_jpeg()
                            .map(|bytes| AlignedVec::from_iter(0, bytes))
                    })?
                    .map_err(|e| JsNativeError::error().with_message(e.to_string()))?;
                    let buffer = JsArrayBuffer::from_byte_block(bytes, ctx)?;
                    Ok(JsUint8Array::from_array_buffer(buffer, ctx)?.into())
                }),
            );
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ()
            .with_message("use Image.decode or Image.fromTensor")
            .into())
    }

    fn object_constructor(
        instance: &JsObject<Self>,
        _: &[JsValue],
        ctx: &mut Context,
    ) -> JsResult<()> {
        let frame = instance.borrow().data().0.clone();
        let object = instance.clone().upcast();
        for (key, value) in [
            ("width", JsValue::from(frame.width())),
            ("height", frame.height().into()),
            ("format", js_string!(Image::FORMAT).into()),
        ] {
            object.define_property_or_throw(
                js_string!(key),
                PropertyDescriptor::builder()
                    .value(value)
                    .enumerable(true)
                    .writable(false)
                    .configurable(false),
                ctx,
            )?;
        }
        Ok(())
    }
}
