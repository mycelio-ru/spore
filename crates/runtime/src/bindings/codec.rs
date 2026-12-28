use super::bytes::Bytes;
use crate::executor::fiber;
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction,
    class::{Class, ClassBuilder},
    js_string,
    object::builtins::JsArray,
    property::{Attribute, PropertyKey},
    value::JsVariant,
};
use boa_gc::{Finalize, Trace};
use serde_json::{Map, Number, Value};
use std::collections::HashSet;

fn invalid(message: &str) -> boa_engine::JsError {
    JsNativeError::typ().with_message(message.to_owned()).into()
}

fn unicode(text: &JsString) -> JsResult<String> {
    text.to_std_string()
        .map_err(|_| invalid("unpaired UTF-16 surrogate"))
}

fn json(
    value: &JsValue,
    seen: &mut HashSet<JsObject>,
    batch: &mut fiber::Batch,
    depth: usize,
    ctx: &mut Context,
) -> JsResult<Value> {
    Ok(match value.variant() {
        JsVariant::Null => Value::Null,
        JsVariant::Boolean(v) => Value::Bool(v),
        JsVariant::Integer32(v) => Value::from(v),
        JsVariant::Float64(v) => {
            Value::Number(Number::from_f64(v).ok_or_else(|| invalid("expected finite number"))?)
        }
        JsVariant::String(v) => Value::String(unicode(&v)?),
        JsVariant::Object(obj) => {
            // Keep every encoded tree within serde_json's default decoder nesting limit.
            if depth >= 127 {
                return Err(invalid("JSON nesting exceeds 127 containers"));
            }
            if !seen.insert(obj.clone()) {
                return Err(invalid("expected a tree; repeated object reference"));
            }
            let proto = obj.prototype();
            let ctors = ctx.intrinsics().constructors();
            let array = obj.is_array();
            if array && proto != Some(ctors.array().prototype())
                || !array
                    && (!obj.is_ordinary()
                        || (proto.is_some() && proto != Some(ctors.object().prototype())))
            {
                return Err(invalid("expected plain JSON object or array"));
            }
            let mut fields = Map::new();
            let mut items = Vec::new();
            for key in obj.own_property_keys(ctx)? {
                if array && key == PropertyKey::from(js_string!("length")) {
                    continue;
                }
                batch.step(ctx)?;
                let desc = obj
                    .borrow()
                    .properties()
                    .get(&key)
                    .ok_or_else(|| invalid("missing own property"))?;
                if desc.enumerable() != Some(true) {
                    return Err(invalid("expected enumerable property"));
                }
                let child = desc
                    .value()
                    .ok_or_else(|| invalid("accessors are not JSON data"))?;
                if array {
                    let PropertyKey::Index(index) = key else {
                        return Err(invalid("unexpected array property"));
                    };
                    if index.get() as usize != items.len() {
                        return Err(invalid("expected dense array"));
                    }
                    items.push(json(child, seen, batch, depth + 1, ctx)?);
                } else {
                    let name = match key {
                        PropertyKey::String(name) => unicode(&name)?,
                        PropertyKey::Index(i) => i.get().to_string(),
                        PropertyKey::Symbol(_) => return Err(invalid("expected string key")),
                    };
                    fields.insert(name, json(child, seen, batch, depth + 1, ctx)?);
                }
            }
            if array {
                if JsArray::from_object(obj)?.length(ctx)? != items.len() as u64 {
                    return Err(invalid("expected dense array"));
                }
                Value::Array(items)
            } else {
                Value::Object(fields)
            }
        }
        _ => return Err(invalid("unsupported JSON value")),
    })
}

#[derive(Trace, Finalize, JsData)]
pub(super) struct Codec;

pub(crate) fn tree(value: &JsValue, ctx: &mut Context) -> JsResult<Value> {
    json(
        value,
        &mut HashSet::new(),
        &mut fiber::Batch::default(),
        0,
        ctx,
    )
}

pub(super) fn marshal(value: &JsValue, ctx: &mut Context) -> JsResult<Vec<u8>> {
    let value = tree(value, ctx)?;
    fiber::blocking(ctx, move || serde_json::to_vec(&value))?.map_err(|e| invalid(&e.to_string()))
}

fn decode(value: &Value, batch: &mut fiber::Batch, ctx: &mut Context) -> JsResult<JsValue> {
    match value {
        Value::Array(values) => {
            let array = JsArray::new(ctx)?;
            for (index, child) in values.iter().enumerate() {
                batch.step(ctx)?;
                let child = decode(child, batch, ctx)?;
                array.create_data_property_or_throw(index, child, ctx)?;
            }
            Ok(array.into())
        }
        Value::Object(fields) => {
            let object = JsObject::with_object_proto(ctx.intrinsics());
            for (key, child) in fields {
                batch.step(ctx)?;
                let child = decode(child, batch, ctx)?;
                object.create_data_property_or_throw(js_string!(key.as_str()), child, ctx)?;
            }
            Ok(object.into())
        }
        _ => JsValue::from_json(value, ctx),
    }
}

pub(super) fn unmarshal(bytes: std::sync::Arc<Vec<u8>>, ctx: &mut Context) -> JsResult<JsValue> {
    let tree = fiber::blocking(ctx, move || serde_json::from_slice(&bytes))?
        .map_err(|e| JsNativeError::syntax().with_message(e.to_string()))?;
    if fiber::active() {
        decode(&tree, &mut fiber::Batch::default(), ctx)
    } else {
        JsValue::from_json(&tree, ctx)
    }
}

impl Class for Codec {
    const NAME: &'static str = "Codec";
    const ATTRIBUTES: Attribute = Attribute::empty();

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class
            .static_method(
                js_string!("marshal"),
                1,
                NativeFunction::from_fn_ptr(|_, args, ctx| {
                    let bytes = marshal(args.get_or_undefined(0), ctx)?;
                    Ok(Bytes::from_data(bytes.into(), ctx)?.into())
                }),
            )
            .static_method(
                js_string!("unmarshal"),
                1,
                NativeFunction::from_fn_ptr(|_, args, ctx| {
                    let bytes = Bytes::from_value(args.get_or_undefined(0))?;
                    unmarshal(bytes.0.clone(), ctx)
                }),
            );
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(invalid("use Codec.marshal or Codec.unmarshal"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use boa_engine::Source;
    use std::sync::Arc;

    fn context() -> JsResult<Context> {
        let mut ctx = Context::default();
        ctx.register_global_class::<Bytes>()?;
        ctx.register_global_class::<Codec>()?;
        Ok(ctx)
    }

    #[test]
    fn metadata_crosses_contexts_as_utf8_bytes() -> JsResult<()> {
        let mut sender = context()?;
        let encoded = sender.eval(Source::from_bytes(r#"
            Codec.marshal({ label: "ёж", items: [null, true, -0, 1.2345678901234567], ["__proto__"]: 7 })
        "#))?;
        let bytes = Bytes::from_value(&encoded)?;
        assert!(
            std::str::from_utf8(bytes.as_slice())
                .unwrap()
                .contains("ёж")
        );
        drop(sender);
        let mut receiver = context()?;
        let packet = Bytes::from_data(bytes, &mut receiver)?;
        receiver.register_global_property(js_string!("packet"), packet, Attribute::empty())?;
        let ok = receiver.eval(Source::from_bytes(
            r#"
            const a = Codec.unmarshal(packet), b = Codec.unmarshal(packet);
            a.items[0] = 9;
            a !== b && b.label === "ёж" && b.items[0] === null && b.items[1] === true &&
            Object.is(b.items[2], -0) && b.items[3] === 1.2345678901234567 &&
            b.__proto__ === 7 && Object.getPrototypeOf(b) === Object.prototype
        "#,
        ))?;
        assert_eq!(ok.as_boolean(), Some(true));
        Ok(())
    }

    #[test]
    fn invalid_inputs_throw_without_coercion_or_byte_mutation() -> JsResult<()> {
        let mut ctx = context()?;
        ctx.register_global_class::<crate::bindings::image::Frame>()?;
        let image = crate::bindings::image::wrap(
            Arc::new(image::Image::from_rgb8(1, 1, vec![0; 3]).unwrap()),
            &mut ctx,
        )?;
        ctx.register_global_property(js_string!("frame"), image, Attribute::empty())?;
        ctx.eval(Source::from_bytes(
            r#"
            const shared = {}, cycle = {}; cycle.self = cycle;
            const bad = [undefined, NaN, Infinity, 1n, Symbol(), () => 1, new Date(), new Map(),
                {frame}, cycle, [shared, shared], [1,,3], Array(2), [undefined], {x:undefined},
                "\uD800", {["\uDC00"]: 1}, {[Symbol()]: 1}, Object.create({}),
                { get x() { throw Error("getter executed"); } },
                { toJSON() { throw Error("toJSON executed"); } }];
            for (const value of bad) {
                try { Codec.marshal(value); throw Error("accepted invalid value"); }
                catch (e) { if (!(e instanceof TypeError)) throw e; }
            }
            for (const raw of [[34,255,34],[123],[49,32,50],[34,92,117,68,56,48,48,34]]) {
                const bytes = Bytes.copyFrom(Uint8Array.from(raw));
                try { Codec.unmarshal(bytes); throw Error("accepted invalid JSON"); }
                catch(e) { if (!(e instanceof SyntaxError)) throw e; }
                if (bytes.toUint8Array().join() !== raw.join()) throw Error("bytes changed");
            }
        "#,
        ))?;
        Ok(())
    }
}
