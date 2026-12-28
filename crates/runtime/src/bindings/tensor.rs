use crate::executor::fiber;
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsResult, JsValue, NativeFunction,
    builtins::typed_array::TypedArrayKind,
    class::{Class, ClassBuilder},
    js_string,
    object::{
        FunctionObjectBuilder,
        builtins::{
            AlignedVec, JsArray, JsArrayBuffer, JsFloat32Array, JsTypedArray, JsUint8Array,
        },
    },
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use std::ops::Range;
use tensor::{DType, Tensor as NativeTensor, TensorError};

#[derive(Trace, Finalize, JsData)]
pub(super) struct Tensor(#[unsafe_ignore_trace] NativeTensor); // Rust-owned numeric storage only.

pub(super) fn native(value: &JsValue) -> JsResult<NativeTensor> {
    value
        .as_object()
        .and_then(|object| object.downcast_ref::<Tensor>().map(|t| t.0.clone()))
        .ok_or_else(|| JsNativeError::typ().with_message("expected Tensor").into())
}

fn range_error(error: TensorError) -> JsNativeError {
    JsNativeError::range().with_message(error.to_string())
}

pub(super) fn wrap(
    tensor: Result<NativeTensor, TensorError>,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    Ok(Tensor::from_data(Tensor(tensor.map_err(range_error)?), ctx)?.into())
}

fn array(value: &JsValue) -> JsResult<JsArray> {
    JsArray::from_object(
        value
            .as_object()
            .ok_or_else(|| JsNativeError::typ().with_message("expected Array"))?,
    )
}

pub(super) fn index(value: JsValue) -> JsResult<usize> {
    let n = value
        .as_number()
        .ok_or_else(|| JsNativeError::typ().with_message("expected a number"))?;
    if n.fract() != 0.0 || !(0.0..=9_007_199_254_740_991.0).contains(&n) {
        return Err(JsNativeError::range()
            .with_message("expected a nonnegative safe integer")
            .into());
    }
    usize::try_from(n as u64).map_err(|_| {
        JsNativeError::range()
            .with_message("index exceeds platform limit")
            .into()
    })
}

fn indices(value: &JsValue, ctx: &mut Context) -> JsResult<Vec<usize>> {
    let values = array(value)?;
    (0..values.length(ctx)?)
        .map(|i| index(values.get(i, ctx)?))
        .collect()
}

fn ranges(value: &JsValue, ctx: &mut Context) -> JsResult<Vec<Range<usize>>> {
    let values = array(value)?;
    (0..values.length(ctx)?)
        .map(|i| {
            let pair = array(&values.get(i, ctx)?)?;
            if pair.length(ctx)? != 2 {
                return Err(JsNativeError::range()
                    .with_message("expected [start, end]")
                    .into());
            }
            let start = index(pair.get(0, ctx)?)?;
            let end = index(pair.get(1, ctx)?)?;
            Ok(start..end)
        })
        .collect()
}

pub(super) fn parse_dtype(value: JsValue) -> JsResult<DType> {
    if value.is_undefined() || value.as_string() == Some(js_string!("float32")) {
        Ok(DType::Float32)
    } else if value.as_string() == Some(js_string!("uint8")) {
        Ok(DType::Uint8)
    } else {
        Err(JsNativeError::typ()
            .with_message("expected uint8 or float32 dtype")
            .into())
    }
}

fn from_shape(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let shape = indices(args.get_or_undefined(0), ctx)?;
    let options = args.get_or_undefined(1);
    let dtype = if options.is_undefined() {
        JsValue::undefined()
    } else {
        options
            .as_object()
            .ok_or_else(|| JsNativeError::typ().with_message("expected Tensor options"))?
            .get(js_string!("dtype"), ctx)?
    };
    let dtype = parse_dtype(dtype)?;
    wrap(
        fiber::blocking(ctx, move || NativeTensor::from_shape(&shape, dtype))?,
        ctx,
    )
}

fn from_typed_array(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let shape = indices(args.get_or_undefined(1), ctx)?;
    let object = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("expected TypedArray"))?;
    let view = JsTypedArray::from_object(object.clone())?;
    let dtype = match view.kind() {
        Some(TypedArrayKind::Uint8) => DType::Uint8,
        Some(TypedArrayKind::Float32) => DType::Float32,
        _ => {
            return Err(JsNativeError::typ()
                .with_message("expected Uint8Array or Float32Array")
                .into());
        }
    };
    // The intrinsic validates detached and out-of-bounds views, even when length is zero.
    view.at(0, ctx)?;
    let expected = dtype.element_count(&shape).map_err(range_error)?;
    let actual = view.length(ctx)?;
    if expected != actual {
        return Err(range_error(TensorError::LengthMismatch { expected, actual }).into());
    }
    let tensor = match dtype {
        DType::Uint8 => NativeTensor::from_u8(
            &shape,
            crate::bindings::bytes::copy(JsUint8Array::from_object(object)?, ctx)?,
        ),
        DType::Float32 => NativeTensor::from_f32(
            &shape,
            super::bytes::numbers(&view, ctx, |value| value as f32)?,
        ),
    };
    wrap(tensor, ctx)
}

impl Class for Tensor {
    const NAME: &'static str = "Tensor";
    const ATTRIBUTES: Attribute = Attribute::empty();

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let shape = FunctionObjectBuilder::new(
            class.context().realm(),
            NativeFunction::from_fn_ptr(|this, _, ctx| {
                let t = native(this)?;
                Ok(JsArray::from_iter(t.shape().iter().copied().map(JsValue::from), ctx).into())
            }),
        )
        .build();
        let dtype = FunctionObjectBuilder::new(
            class.context().realm(),
            NativeFunction::from_fn_ptr(|this, _, _| {
                Ok(match native(this)?.dtype() {
                    DType::Uint8 => js_string!("uint8"),
                    DType::Float32 => js_string!("float32"),
                }
                .into())
            }),
        )
        .build();
        class
            .accessor(
                js_string!("shape"),
                Some(shape),
                None,
                Attribute::ENUMERABLE,
            )
            .accessor(
                js_string!("dtype"),
                Some(dtype),
                None,
                Attribute::ENUMERABLE,
            )
            .static_method(
                js_string!("fromShape"),
                1,
                NativeFunction::from_fn_ptr(from_shape),
            )
            .static_method(
                js_string!("fromTypedArray"),
                2,
                NativeFunction::from_fn_ptr(from_typed_array),
            )
            .method(
                js_string!("slice"),
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    wrap(
                        native(this)?.slice(&ranges(args.get_or_undefined(0), ctx)?),
                        ctx,
                    )
                }),
            )
            .method(
                js_string!("transpose"),
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    wrap(
                        native(this)?.transpose(&indices(args.get_or_undefined(0), ctx)?),
                        ctx,
                    )
                }),
            )
            .method(
                js_string!("reshape"),
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let tensor = native(this)?;
                    let shape = indices(args.get_or_undefined(0), ctx)?;
                    wrap(fiber::blocking(ctx, move || tensor.reshape(&shape))?, ctx)
                }),
            )
            .method(
                js_string!("toTypedArray"),
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| {
                    let tensor = native(this)?;
                    let dtype = tensor.dtype();
                    let bytes = fiber::blocking(ctx, move || match dtype {
                        DType::Uint8 => {
                            AlignedVec::from_iter(0, tensor.shared_u8().unwrap().iter().copied())
                        }
                        DType::Float32 => AlignedVec::from_iter(
                            0,
                            tensor.iter_f32().unwrap().flat_map(f32::to_ne_bytes),
                        ),
                    })?;
                    let buffer = JsArrayBuffer::from_byte_block(bytes, ctx)?;
                    Ok(match dtype {
                        DType::Uint8 => JsUint8Array::from_array_buffer(buffer, ctx)?.into(),
                        DType::Float32 => JsFloat32Array::from_array_buffer(buffer, ctx)?.into(),
                    })
                }),
            );
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ()
            .with_message("use Tensor.fromShape or Tensor.fromTypedArray")
            .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use boa_engine::Source;

    #[test]
    fn typed_subarrays_views_and_exports_have_independent_lifetimes() -> JsResult<()> {
        let ctx = &mut Context::default();
        ctx.register_global_class::<Tensor>()?;
        ctx.eval(Source::from_bytes(
            r#"
            function makeView(Type) {
                const input = new Type([9, 0, 1, 2, 3, 4, 5, 8]);
                const t = Tensor.fromTypedArray(input.subarray(1, 7), [2, 3]);
                input.fill(99);
                const view = t.slice([[0, 2], [1, 3]]).transpose([1, 0]);
                view.shape.fill(100);
                view.toTypedArray().fill(42);
                return view;
            }
            const bytes = makeView(Uint8Array), floats = makeView(Float32Array);
        "#,
        ))?;
        boa_gc::force_collect();
        ctx.eval(Source::from_bytes(r#"
            for (const [view, Type, dtype] of [[bytes, Uint8Array, "uint8"], [floats, Float32Array, "float32"]]) {
                const flat = view.reshape([4]);
                const out = flat.toTypedArray();
                if (!(flat instanceof Tensor) || flat.dtype !== dtype || flat.shape.join() !== "4" ||
                    view.shape.join() !== "2,2" || !(out instanceof Type) || out.join() !== "1,4,2,5")
                    throw Error("invalid view after collection");
                if (Reflect.set(view, "dtype", "other") || Reflect.set(view, "shape", [])) throw Error("mutable metadata");
            }
            const input = new Float32Array([10, -1.25, -0, Infinity, NaN, 20]).subarray(1, 5);
            const out = Tensor.fromTypedArray(input, [4]).toTypedArray();
            if (!out.every((x, i) => Object.is(x, input[i]))) throw Error("float32 values changed");
            const scalar = Tensor.fromShape([]);
            if (scalar.shape.length || scalar.dtype !== "float32" || scalar.toTypedArray().join() !== "0")
                throw Error("invalid default scalar");
            if (Tensor.fromShape([2,0], {dtype:"uint8"}).toTypedArray().length) throw Error("invalid empty tensor");
        "#))?;
        Ok(())
    }

    #[test]
    fn rejects_invalid_arguments_with_js_errors() -> JsResult<()> {
        let ctx = &mut Context::default();
        ctx.register_global_class::<Tensor>()?;
        ctx.register_global_builtin_callable(
            js_string!("detach"),
            1,
            boa_engine::NativeFunction::from_fn_ptr(|_, args, _| {
                let buffer = boa_engine::object::builtins::JsArrayBuffer::from_object(
                    args[0].as_object().unwrap(),
                )?;
                buffer.detach(&JsValue::undefined())?;
                Ok(JsValue::undefined())
            }),
        )?;
        ctx.eval(Source::from_bytes(r#"
            const t = Tensor.fromShape([2, 2]);
            function rejects(ErrorType, fn) {
                try { fn(); } catch (e) { if (e instanceof ErrorType) return; throw e; }
                throw Error("expected " + ErrorType.name);
            }
            for (const fn of [
                () => new Tensor(), () => Tensor.fromShape("2"), () => Tensor.fromShape(["2"]),
                () => Tensor.fromShape([], null), () => Tensor.fromShape([], {dtype:"float64"}),
                () => Tensor.fromTypedArray(new Uint8ClampedArray(1), []),
                () => Tensor.fromTypedArray([1], []), () => t.slice([1, 2]),
                () => Tensor.prototype.toTypedArray.call({})
            ]) rejects(TypeError, fn);
            for (const fn of [
                () => Tensor.fromShape([-1]), () => Tensor.fromShape([1.5]), () => Tensor.fromShape([NaN]),
                () => Tensor.fromShape([2**53]), () => Tensor.fromShape([2**52, 4096]),
                () => Tensor.fromTypedArray(new Float32Array(2), [3]), () => t.reshape([3]),
                () => t.transpose([0,0]), () => t.transpose([1]), () => t.slice([[1],[0,2]]),
                () => t.slice([[0,2],[0,3]])
            ]) rejects(RangeError, fn);
            for (const Type of [Uint8Array, Float32Array]) {
                const input = new Type(2);
                detach(input.buffer);
                rejects(TypeError, () => Tensor.fromTypedArray(input, [0]));
            }
        "#))?;
        Ok(())
    }
}
