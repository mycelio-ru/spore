use crate::executor::fiber;
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsValue, NativeFunction,
    class::{Class, ClassBuilder},
    js_string,
    object::builtins::{AlignedVec, JsArrayBuffer, JsTypedArray, JsUint8Array},
    property::{Attribute, PropertyDescriptor},
};
use boa_gc::{Finalize, Trace};
use std::sync::Arc;

// Moving the Vec into the Arc preserves the allocation produced by copyFrom.
#[derive(Clone, Trace, Finalize, JsData)]
pub(super) struct Bytes(#[unsafe_ignore_trace] pub(super) Arc<Vec<u8>>);

impl From<Vec<u8>> for Bytes {
    fn from(data: Vec<u8>) -> Self {
        Self(Arc::new(data))
    }
}

impl Bytes {
    pub(super) fn from_value(value: &JsValue) -> JsResult<Self> {
        value
            .as_object()
            .and_then(|object| object.downcast_ref::<Self>().map(|bytes| bytes.clone()))
            .ok_or_else(|| JsNativeError::typ().with_message("expected Bytes").into())
    }

    pub(super) fn as_slice(&self) -> &[u8] {
        self.0.as_slice()
    }
}

const CHUNK: usize = 64 * 1024;

// Shared buffers must be read through the typed array's own accessors.
pub(super) fn numbers<T>(
    view: &JsTypedArray,
    ctx: &mut Context,
    convert: impl Fn(f64) -> T,
) -> JsResult<Vec<T>> {
    let len = view.length(ctx)?;
    let mut out = Vec::with_capacity(len);
    for index in 0..len {
        if index > 0 && index % 1024 == 0 {
            fiber::pause(ctx)?;
        }
        let value = view.get(index, ctx)?.to_number(ctx)?;
        out.push(convert(value));
    }
    Ok(out)
}

pub(super) fn copy(view: JsUint8Array, ctx: &mut Context) -> JsResult<Vec<u8>> {
    let len = view.byte_length(ctx)?;
    if len <= CHUNK || !fiber::active() {
        return view.to_vec(ctx);
    }
    let raw = view.buffer(ctx)?.as_object().expect("typed array buffer");
    let Ok(buffer) = JsArrayBuffer::from_object(raw) else {
        return numbers(&view, ctx, |value| value as u8);
    };
    let offset = view.byte_offset(ctx)?;
    let mut bytes = Vec::with_capacity(len);
    for start in (0..len).step_by(CHUNK) {
        if start != 0 {
            fiber::pause(ctx)?;
        }
        let end = start.saturating_add(CHUNK).min(len);
        let invalid = || JsNativeError::typ().with_message("detached or out-of-bounds Uint8Array");
        let data = buffer.data().ok_or_else(invalid)?;
        bytes.extend_from_slice(data.get(offset + start..offset + end).ok_or_else(invalid)?);
    }
    Ok(bytes)
}

impl Class for Bytes {
    const NAME: &'static str = "Bytes";
    const ATTRIBUTES: Attribute = Attribute::empty();

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class
            .static_method(
                js_string!("copyFrom"),
                1,
                NativeFunction::from_fn_ptr(|_, args, ctx| {
                    let object = args
                        .get_or_undefined(0)
                        .as_object()
                        .ok_or_else(|| JsNativeError::typ().with_message("expected Uint8Array"))?;
                    let data = copy(JsUint8Array::from_object(object)?, ctx)?;
                    Ok(Self::from_data(data.into(), ctx)?.into())
                }),
            )
            .method(
                js_string!("toUint8Array"),
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| {
                    let bytes = Self::from_value(this)?;
                    if bytes.as_slice().len() <= CHUNK || !fiber::active() {
                        return Ok(
                            JsUint8Array::from_iter(bytes.as_slice().iter().copied(), ctx)?.into(),
                        );
                    }
                    let data = bytes.0.clone();
                    let block = fiber::blocking(ctx, move || {
                        AlignedVec::from_iter(0, data.iter().copied())
                    })?;
                    let buffer = JsArrayBuffer::from_byte_block(block, ctx)?;
                    Ok(JsUint8Array::from_array_buffer(buffer, ctx)?.into())
                }),
            );
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ()
            .with_message("use Bytes.copyFrom(view)")
            .into())
    }

    fn object_constructor(
        instance: &JsObject<Self>,
        _: &[JsValue],
        ctx: &mut Context,
    ) -> JsResult<()> {
        let length = instance.borrow().data().as_slice().len();
        instance.clone().upcast().define_property_or_throw(
            js_string!("byteLength"),
            PropertyDescriptor::builder()
                .value(length)
                .enumerable(true)
                .writable(false)
                .configurable(false),
            ctx,
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use boa_engine::Source;

    #[test]
    fn wrappers_share_storage_and_js_views_are_independent() -> JsResult<()> {
        let mut sender = Context::default();
        sender.register_global_class::<Bytes>()?;
        let original = sender.eval(Source::from_bytes(r#"
            const input = new Uint8Array([9, 1, 2, 8]);
            const bytes = Bytes.copyFrom(input.subarray(1, 3));
            input.fill(0);
            bytes.toUint8Array().fill(42);
            if (Reflect.set(bytes, "byteLength", 5) || bytes.byteLength !== 2) throw Error("mutable length");
            const empty = Bytes.copyFrom(input.subarray(2, 2));
            if (empty.byteLength || empty.toUint8Array().length) throw Error("empty view");
            bytes
        "#))?;
        let bytes = Bytes::from_value(&original)?;
        let mut receiver = Context::default();
        receiver.register_global_class::<Bytes>()?;
        let copy: JsValue = Bytes::from_data(bytes.clone(), &mut receiver)?.into();
        assert!(Arc::ptr_eq(&bytes.0, &Bytes::from_value(&copy)?.0));
        drop(sender);
        receiver.register_global_property(js_string!("received"), copy, Attribute::empty())?;
        let ok = receiver.eval(Source::from_bytes(
            "received instanceof Bytes && received.toUint8Array().join() === '1,2'",
        ))?;
        assert_eq!(ok.as_boolean(), Some(true));
        Ok(())
    }
}
