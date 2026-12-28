use super::*;
use crate::bindings::{bytes::Bytes, tensor};
use boa_engine::{
    JsString,
    builtins::typed_array::TypedArrayKind,
    object::builtins::{JsTypedArray, JsUint8Array},
    property::PropertyKey,
    value::JsVariant,
};
use database::{
    params,
    surrealdb::types::{
        Array, Number, RecordId, RecordIdKey, RecordIdKeyRange, SurrealValue, ToSql,
    },
};
use std::{collections::HashSet, sync::Arc};

#[derive(Trace, Finalize, JsData)]
pub(super) struct NativeValue(#[unsafe_ignore_trace] pub Value);

impl Class for NativeValue {
    const NAME: &'static str = "DatabaseValue";
    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class
            .static_method(
                js_string!("recordId"),
                2,
                NativeFunction::from_fn_ptr(record_id),
            )
            .method(
                js_string!("toString"),
                0,
                NativeFunction::from_fn_ptr(|this, _, _| {
                    let value = unwrap(this).ok_or_else(|| invalid("expected DatabaseValue"))?;
                    Ok(js_string!(value.to_sql()).into())
                }),
            );
        class.static_method(
            js_string!("recordRange"),
            3,
            NativeFunction::from_fn_ptr(|_, args, c| {
                use std::ops::Bound;
                let name = string(args.get_or_undefined(0))?;
                let bound = |v: &JsValue, included, c: &mut Context| -> JsResult<_> {
                    if v.is_undefined() {
                        return Ok(Bound::Unbounded);
                    }
                    let key = RecordIdKey::from_value(input(v, c)?)
                        .map_err(|_| invalid("invalid record key"))?;
                    Ok(if included {
                        Bound::Included(key)
                    } else {
                        Bound::Excluded(key)
                    })
                };
                let opts = args.get_or_undefined(3);
                let options = options(opts, c)?;
                let flag = |name, default| -> JsResult<bool> {
                    options
                        .get(name)
                        .map(|v| {
                            bool::from_value(v.clone())
                                .map_err(|_| invalid("range bounds must be boolean"))
                        })
                        .unwrap_or(Ok(default))
                };
                let start = bound(args.get_or_undefined(1), flag("startInclusive", true)?, c)?;
                let end = bound(args.get_or_undefined(2), flag("endInclusive", false)?, c)?;
                let range = RecordIdKey::Range(Box::new(RecordIdKeyRange { start, end }));
                Ok(NativeValue::from_data(
                    NativeValue(Value::RecordId(RecordId::new(name, range))),
                    c,
                )?
                .into())
            }),
        );
        Ok(())
    }
    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(invalid(
            "use DatabaseValue.recordId or a typed query result",
        ))
    }
}

fn record_id(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let table = string(args.get_or_undefined(0))?;
    let key = RecordIdKey::from_value(input(args.get_or_undefined(1), ctx)?)
        .map_err(|_| invalid("invalid record key"))?;
    Ok(
        NativeValue::from_data(NativeValue(Value::RecordId(RecordId::new(table, key))), ctx)?
            .into(),
    )
}

fn unwrap(value: &JsValue) -> Option<Value> {
    value
        .as_object()?
        .downcast_ref::<NativeValue>()
        .map(|v| v.0.clone())
}

#[derive(Trace, Finalize, JsData)]
struct Packed(#[unsafe_ignore_trace] Arc<Vec<u8>>);

pub(super) fn vector(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let bytes = Bytes::from_value(args.get_or_undefined(0))?;
    let options = args
        .get_or_undefined(1)
        .as_object()
        .ok_or_else(|| invalid("expected vector options"))?;
    if string(&options.get(js_string!("dtype"), ctx)?)? != "float32"
        || string(&options.get(js_string!("byteOrder"), ctx)?)? != "little"
    {
        return Err(invalid("expected float32 little-endian vector"));
    }
    if bytes.0.is_empty() || !bytes.0.len().is_multiple_of(4) {
        return Err(JsNativeError::range()
            .with_message("invalid packed vector byte length")
            .into());
    }
    Ok(JsObject::from_proto_and_data(None, Packed(bytes.0.clone())).into())
}

pub(super) fn input(value: &JsValue, ctx: &mut Context) -> JsResult<Value> {
    encode(value, &mut HashSet::new(), ctx)
}

fn unicode(s: &JsString) -> JsResult<String> {
    s.to_std_string()
        .map_err(|_| invalid("invalid Unicode string"))
}

fn encode(value: &JsValue, active: &mut HashSet<JsObject>, ctx: &mut Context) -> JsResult<Value> {
    Ok(match value.variant() {
        JsVariant::Undefined => Value::None,
        JsVariant::Null => Value::Null,
        JsVariant::Boolean(v) => Value::Bool(v),
        JsVariant::Integer32(v) => Value::Number(Number::Int(i64::from(v))),
        JsVariant::Float64(v) if v.is_finite() => {
            if v.fract() == 0.0 && v.abs() <= 9_007_199_254_740_991.0 {
                Value::Number(Number::Int(v as i64))
            } else {
                Value::Number(Number::Float(v))
            }
        }
        JsVariant::BigInt(i) => Value::Number(Number::Int(
            i.to_string_radix(10)
                .parse()
                .map_err(|_| invalid("integer exceeds int64"))?,
        )),
        JsVariant::String(v) => Value::String(unicode(&v)?),
        JsVariant::Object(obj) => {
            if let Some(v) = unwrap(value) {
                return Ok(v);
            }
            if let Some(v) = obj.downcast_ref::<Packed>() {
                return params::packed_f32_le(&v.0).map_err(|e| invalid(e.to_string()));
            }
            if let Some(bytes) = obj.downcast_ref::<Bytes>() {
                return Ok(params::shared_bytes(bytes.0.clone()));
            }
            if obj.is::<tensor::Tensor>() {
                return params::tensor_vector(&tensor::native(value)?)
                    .map_err(|e| invalid(e.to_string()));
            }
            if let Ok(view) = JsTypedArray::from_object(obj.clone()) {
                view.at(0, ctx)?;
                return match view.kind() {
                    Some(TypedArrayKind::Uint8) => Ok(params::owned_bytes(
                        crate::bindings::bytes::copy(JsUint8Array::from_object(obj)?, ctx)?,
                    )),
                    Some(TypedArrayKind::Float32 | TypedArrayKind::Float64) => {
                        let values = crate::bindings::bytes::numbers(&view, ctx, |x| x)?;
                        let large = values.len() > 1024;
                        let convert = move || params::numeric_array(values.into_iter());
                        if large {
                            crate::executor::fiber::blocking(ctx, convert)?
                        } else {
                            convert()
                        }
                        .map_err(|e| invalid(e.to_string()))
                    }
                    _ => Err(invalid("unsupported typed array")),
                };
            }
            if active.len() >= 128 || !active.insert(obj.clone()) {
                return Err(invalid("cyclic or deeply nested database value"));
            }
            let result = if obj.is_array() {
                let array = JsArray::from_object(obj.clone())?;
                let mut out = Array::new();
                for i in 0..array.length(ctx)? {
                    out.push(encode(&array.get(i, ctx)?, active, ctx)?);
                }
                Value::Array(out)
            } else {
                if !obj.is_ordinary()
                    || obj
                        .prototype()
                        .is_some_and(|p| p != ctx.intrinsics().constructors().object().prototype())
                {
                    return Err(invalid("expected a plain parameter object"));
                }
                let mut out = Object::new();
                for key in obj.own_property_keys(ctx)? {
                    if !obj
                        .borrow()
                        .properties()
                        .get(&key)
                        .is_some_and(|d| d.enumerable() == Some(true))
                    {
                        continue;
                    }
                    let name = match &key {
                        PropertyKey::String(s) => unicode(s)?,
                        PropertyKey::Index(i) => i.get().to_string(),
                        PropertyKey::Symbol(_) => return Err(invalid("expected string key")),
                    };
                    out.insert(name, encode(&obj.get(key, ctx)?, active, ctx)?);
                }
                Value::Object(out)
            };
            active.remove(&obj);
            result
        }
        _ => return Err(invalid("unsupported database value")),
    })
}

pub(super) fn options(value: &JsValue, ctx: &mut Context) -> JsResult<Object> {
    if value.is_undefined() {
        Ok(Object::new())
    } else {
        object(value, ctx)
    }
}

pub(super) fn object(value: &JsValue, ctx: &mut Context) -> JsResult<Object> {
    match input(value, ctx)? {
        Value::Object(o) => Ok(o),
        _ => Err(invalid("expected parameter object")),
    }
}

pub(super) fn output(value: Value, typed: bool, ctx: &mut Context) -> JsResult<JsValue> {
    Ok(match value {
        Value::None => JsValue::undefined(),
        Value::Null => JsValue::null(),
        Value::Bool(b) => b.into(),
        Value::String(s) => js_string!(s).into(),
        Value::Number(Number::Int(i)) if i.unsigned_abs() <= 9_007_199_254_740_991 => i.into(),
        Value::Number(Number::Int(_)) if !typed => {
            return Err(JsNativeError::range()
                .with_message("integer outside JS safe range; use queryTyped")
                .into());
        }
        Value::Number(Number::Int(i)) => boa_engine::JsBigInt::from(i).into(),
        Value::Number(Number::Float(f)) if !typed || (f.is_finite() && f.fract() != 0.0) => {
            f.into()
        }
        Value::Number(
            n @ (Number::I8(_)
            | Number::U8(_)
            | Number::I16(_)
            | Number::U16(_)
            | Number::I32(_)
            | Number::U32(_)
            | Number::U64(_)
            | Number::F16(_)
            | Number::F32(_)),
        ) if !typed => {
            if matches!(n, Number::U64(x) if x > 9_007_199_254_740_991) {
                return Err(JsNativeError::range()
                    .with_message("integer outside JS safe range; use queryTyped")
                    .into());
            }
            n.to_f64()
                .ok_or_else(|| invalid("unsupported number"))?
                .into()
        }
        Value::Bytes(bytes) => {
            Bytes::from_data(Bytes::from(Vec::from(bytes.into_inner())), ctx)?.into()
        }
        Value::RecordId(id) if !typed => js_string!(id.to_sql()).into(),
        Value::Datetime(d) if !typed => js_string!(d.to_string()).into(),
        Value::Object(o) => {
            let object = JsObject::with_null_proto();
            for (name, item) in o {
                let child = output(item, typed, ctx)?;
                object.create_data_property_or_throw(js_string!(name), child, ctx)?;
            }
            object.into()
        }
        Value::Array(a) => {
            let items = a
                .into_iter()
                .map(|item| output(item, typed, ctx))
                .collect::<JsResult<Vec<_>>>()?;
            JsArray::from_iter(items, ctx).into()
        }
        other if typed => NativeValue::from_data(NativeValue(other), ctx)?.into(),
        _ => return Err(invalid("unsupported simple result; use queryTyped")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use boa_engine::object::builtins::JsArrayBuffer;

    #[test]
    fn detached_view_is_rejected_and_native_parameter_survives_gc() {
        let ctx = &mut Context::default();
        let buffer = JsArrayBuffer::new(4, ctx).unwrap();
        let view = JsUint8Array::from_array_buffer(buffer.clone(), ctx).unwrap();
        buffer.detach(&JsValue::undefined()).unwrap();
        assert!(input(&view.into(), ctx).is_err());

        ctx.register_global_class::<Bytes>().unwrap();
        let bytes = Bytes::from(vec![0, 255, 7]);
        let weak = Arc::downgrade(&bytes.0);
        let object = Bytes::from_data(bytes, ctx).unwrap();
        let parameter = input(&object.into(), ctx).unwrap();
        boa_gc::force_collect();
        let Value::Bytes(data) = parameter else {
            panic!("expected native bytes")
        };
        assert_eq!(data.as_ptr(), weak.upgrade().unwrap().as_ptr());
        assert_eq!(data.as_ref(), [0, 255, 7]);
        drop(data);
        boa_gc::force_collect();
        assert!(weak.upgrade().is_none());
    }
}
