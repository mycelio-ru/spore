use crate::bindings::image;
use crate::bindings::tensor::{index, native, parse_dtype, wrap};
use crate::executor::fiber;
use boa_engine::{Context, JsArgs, JsNativeError, JsResult, JsValue, js_string};
use ndarray::{Axis, Ix4};
use std::sync::Arc;
use tensor::{DType, Tensor, TensorError};

#[derive(Clone, Copy)]
enum Layout {
    Nhwc,
    Nchw,
}

impl Layout {
    fn parse(value: JsValue) -> JsResult<Self> {
        if value.as_string() == Some(js_string!("NHWC")) {
            Ok(Self::Nhwc)
        } else if value.as_string() == Some(js_string!("NCHW")) {
            Ok(Self::Nchw)
        } else {
            Err(JsNativeError::typ()
                .with_message("expected NHWC or NCHW layout")
                .into())
        }
    }
}

pub(super) fn dimension(value: JsValue, default: Option<u32>) -> JsResult<u32> {
    if let Some(size) = default.filter(|_| value.is_undefined()) {
        return Ok(size);
    }
    u32::try_from(index(value)?)
        .ok()
        .filter(|&n| n > 0)
        .ok_or_else(|| {
            JsNativeError::range()
                .with_message("expected positive u32 image dimension")
                .into()
        })
}

pub(super) fn to_tensor(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let frame =
        image::snapshot(this).ok_or_else(|| JsNativeError::typ().with_message("expected Image"))?;
    let options = args.get_or_undefined(0);
    let mut option = |key| {
        if options.is_undefined() {
            Ok(JsValue::undefined())
        } else {
            options
                .as_object()
                .ok_or_else(|| JsNativeError::typ().with_message("expected conversion options"))?
                .get(key, ctx)
        }
    };
    let dtype = parse_dtype(option(js_string!("dtype"))?)?;
    let layout = option(js_string!("layout"))?;
    let layout = if layout.is_undefined() {
        Layout::Nchw
    } else {
        Layout::parse(layout)?
    };
    let width = dimension(option(js_string!("width"))?, Some(frame.width()))?;
    let height = dimension(option(js_string!("height"))?, Some(frame.height()))?;
    let normalize = option(js_string!("normalize"))?;
    let normalize = if normalize.is_undefined() {
        false
    } else {
        normalize
            .as_boolean()
            .ok_or_else(|| JsNativeError::typ().with_message("expected boolean normalize"))?
    };
    if normalize && dtype == DType::Uint8 {
        return Err(JsNativeError::typ()
            .with_message("normalization requires float32")
            .into());
    }
    if dtype == DType::Uint8 && width == frame.width() && height == frame.height() {
        let pixels = frame.shared_rgb8().insert_axis(Axis(0));
        let array = match layout {
            Layout::Nhwc => pixels,
            Layout::Nchw => pixels.permuted_axes([0, 3, 1, 2]),
        };
        return wrap(Ok(Tensor::from_shared_u8(array.into_dyn())), ctx);
    }
    let result = fiber::blocking(ctx, move || {
        convert_frame(&frame, width, height, layout, dtype, normalize)
    })?;
    wrap(result, ctx)
}

fn convert_frame(
    frame: &::image::Image,
    width: u32,
    height: u32,
    layout: Layout,
    dtype: DType,
    normalize: bool,
) -> Result<Tensor, TensorError> {
    let shape = match layout {
        Layout::Nhwc => [1, height as usize, width as usize, 3],
        Layout::Nchw => [1, 3, height as usize, width as usize],
    };
    let len = dtype.element_count(&shape)?;
    match dtype {
        DType::Uint8 => Tensor::from_u8(
            &shape,
            sample_rgb(frame, width, height, layout, len, |v| v)?,
        ),
        DType::Float32 => {
            let convert = |v| {
                if normalize {
                    f32::from(v) / 255.0
                } else {
                    f32::from(v)
                }
            };
            Tensor::from_f32(
                &shape,
                sample_rgb(frame, width, height, layout, len, convert)?,
            )
        }
    }
}

fn sample_rgb<T: Copy + Default>(
    frame: &::image::Image,
    width: u32,
    height: u32,
    layout: Layout,
    len: usize,
    convert: impl Fn(u8) -> T,
) -> Result<Vec<T>, TensorError> {
    let mut output = Vec::new();
    output.try_reserve_exact(len)?;
    output.resize(len, T::default());
    let (pixel_stride, channel_stride) = match layout {
        Layout::Nhwc => (3, 1),
        Layout::Nchw => (1, len / 3),
    };
    let source = frame.pixels();
    let source_width = frame.width();
    for y in 0..height {
        // u32 coordinates may overflow usize when multiplied, even for a valid resize.
        let sy = (u64::from(y) * u64::from(frame.height()) / u64::from(height)) as usize;
        let row_start = sy * source_width as usize;
        for x in 0..width {
            let sx = (u64::from(x) * u64::from(source_width) / u64::from(width)) as usize;
            let src = (row_start + sx) * 3;
            let dst = (y as usize * width as usize + x as usize) * pixel_stride;
            for channel in 0..3 {
                output[dst + channel * channel_stride] = convert(source[src + channel]);
            }
        }
    }
    Ok(output)
}

pub(super) fn from_tensor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let tensor = native(args.get_or_undefined(0))?;
    let options = args
        .get_or_undefined(1)
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("expected options with layout"))?;
    let layout = Layout::parse(options.get(js_string!("layout"), ctx)?)?;
    let array = tensor
        .shared_u8()
        .ok_or_else(|| JsNativeError::typ().with_message("expected uint8 RGB tensor"))?;
    let batch = array
        .clone()
        .into_dimensionality::<Ix4>()
        .map_err(|_| JsNativeError::range().with_message("expected rank 4 RGB tensor"))?;
    if batch.dim().0 != 1 {
        return Err(JsNativeError::range()
            .with_message("expected one image in batch")
            .into());
    }
    let pixels = batch.index_axis_move(Axis(0), 0);
    let hwc = match layout {
        Layout::Nhwc => pixels,
        Layout::Nchw => pixels.permuted_axes([1, 2, 0]),
    };
    let frame = if hwc.is_standard_layout() {
        ::image::Image::from_hwc_rgb8(hwc)
    } else {
        fiber::blocking(ctx, move || ::image::Image::from_hwc_rgb8(hwc))?
    }
    .map_err(|e| JsNativeError::range().with_message(e.to_string()))?;
    image::wrap(Arc::new(frame), ctx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use boa_engine::{Source, property::Attribute};

    #[test]
    fn rgb_views_share_pixels_and_survive_collection() -> JsResult<()> {
        let ctx = &mut Context::default();
        ctx.register_global_class::<image::Frame>()?;
        ctx.register_global_class::<crate::bindings::tensor::Tensor>()?;
        let pixels: Vec<u8> = (0..18).collect();
        let address = pixels.as_ptr();
        let frame = Arc::new(::image::Image::from_rgb8(3, 2, pixels).unwrap());
        let source = Arc::downgrade(&frame);
        let value = image::wrap(frame, ctx)?;
        ctx.register_global_property(js_string!("frame"), value, Attribute::all())?;
        ctx.eval(Source::from_bytes(
            r#"
            let hwc = frame.toTensor({dtype:"uint8", layout:"NHWC", width:3, height:2});
            let chw = frame.toTensor({dtype:"uint8"});
            if (hwc.shape.join() !== "1,2,3,3" || chw.shape.join() !== "1,3,2,3" ||
                chw.toTypedArray().join() !== "0,3,6,9,12,15,1,4,7,10,13,16,2,5,8,11,14,17")
                throw Error("wrong channel order");
            frame = null;
        "#,
        ))?;
        boa_gc::force_collect();
        assert!(source.upgrade().is_none());
        for name in ["hwc", "chw"] {
            let tensor = native(&ctx.eval(Source::from_bytes(name))?)?;
            assert_eq!(tensor.shared_u8().unwrap().as_ptr(), address);
        }
        ctx.eval(Source::from_bytes(
            r#"
            const full = Image.fromTensor(hwc, {layout:"NHWC"});
            const row = Image.fromTensor(chw.slice([[0,1],[0,3],[1,2],[0,3]]), {layout:"NCHW"});
            hwc = chw = null;
            if (!(row instanceof Image) || row.width !== 3 || row.height !== 1)
                throw Error("invalid image");
        "#,
        ))?;
        boa_gc::force_collect();
        for (name, offset) in [("full", 0), ("row", 9)] {
            let frame = image::snapshot(&ctx.eval(Source::from_bytes(name))?).unwrap();
            assert_eq!(frame.pixels().as_ptr(), address.wrapping_add(offset));
            assert_eq!(frame.pixels(), &(offset as u8..18).collect::<Vec<_>>());
        }
        Ok(())
    }

    #[test]
    fn converts_into_dense_model_order_and_resizes_by_nearest_neighbor() -> JsResult<()> {
        let ctx = &mut Context::default();
        ctx.register_global_class::<image::Frame>()?;
        ctx.register_global_class::<crate::bindings::tensor::Tensor>()?;
        ctx.eval(Source::from_bytes(r#"
            function frame(values, w, h) {
                return Image.fromTensor(Tensor.fromTypedArray(new Uint8Array(values), [1,h,w,3]), {layout:"NHWC"});
            }
            function check(t, dtype, shape, expected, tolerance = 0) {
                const actual = t.toTypedArray();
                if (t.dtype !== dtype || t.shape.join() !== shape.join() || actual.length !== expected.length ||
                    !actual.every((v,i) => Math.abs(v - expected[i]) <= tolerance))
                    throw Error("unexpected tensor " + t.shape + " " + actual);
            }
            const pair = frame([255,0,64, 0,128,255], 2, 1);
            check(pair.toTensor(), "float32", [1,3,1,2], [255,0,0,128,64,255]);
            check(pair.toTensor({normalize:true}), "float32", [1,3,1,2], [1,0,0,128/255,64/255,1], 1e-6);
            const grid = frame(Array.from({length:18}, (_,i) => i), 3, 2);
            // 3x2 -> 2x3 samples columns 0,1 and rows 0,0,1.
            const resized = grid.toTensor({width:2,height:3,dtype:"uint8"});
            check(resized, "uint8", [1,3,3,2], [0,3,0,3,9,12, 1,4,1,4,10,13, 2,5,2,5,11,14]);
            // 3x2 -> 4x1 samples columns 0,0,1,2 and row 0.
            check(grid.toTensor({width:4,height:1,layout:"NHWC",normalize:true}), "float32", [1,1,4,3],
                [0,1,2,0,1,2,3,4,5,6,7,8].map(x => x/255), 1e-6);
            check(grid.toTensor({dtype:"uint8", layout:"NHWC"}), "uint8", [1,2,3,3], Array.from({length:18}, (_,i) => i));
        "#))?;
        let resized = native(&ctx.eval(Source::from_bytes("resized"))?)?;
        assert!(resized.shared_u8().unwrap().is_standard_layout());
        Ok(())
    }

    #[test]
    fn from_tensor_packs_planar_and_strided_tensors_once_at_the_boundary() -> JsResult<()> {
        let ctx = &mut Context::default();
        ctx.register_global_class::<image::Frame>()?;
        ctx.register_global_class::<crate::bindings::tensor::Tensor>()?;
        ctx.eval(Source::from_bytes(
            r#"
            const bytes = Uint8Array.from({length:18}, (_,i) => i);
            const hwc = Tensor.fromTypedArray(bytes, [1,2,3,3]);
            const view = hwc.transpose([0,3,1,2]);
            const planes = Tensor.fromTypedArray(view.toTypedArray(), view.shape);
            const roi = hwc.slice([[0,1],[0,2],[1,3],[0,3]]);
        "#,
        ))?;
        for (name, layout, shared, expected) in [
            ("view", "NCHW", true, (0..18).collect::<Vec<u8>>()),
            ("planes", "NCHW", false, (0..18).collect()),
            (
                "roi",
                "NHWC",
                false,
                vec![3, 4, 5, 6, 7, 8, 12, 13, 14, 15, 16, 17],
            ),
        ] {
            let input = native(&ctx.eval(Source::from_bytes(name))?)?;
            let call = format!("Image.fromTensor({name}, {{layout:'{layout}'}})");
            let frame = image::snapshot(&ctx.eval(Source::from_bytes(&call))?).unwrap();
            assert_eq!(frame.pixels(), expected);
            assert_eq!(
                input.shared_u8().unwrap().as_ptr() == frame.pixels().as_ptr(),
                shared
            );
        }
        Ok(())
    }

    #[test]
    fn conversion_rejects_invalid_options_and_shapes() -> JsResult<()> {
        let ctx = &mut Context::default();
        ctx.register_global_class::<image::Frame>()?;
        ctx.register_global_class::<crate::bindings::tensor::Tensor>()?;
        ctx.eval(Source::from_bytes(r#"
            const rgb = shape => Tensor.fromShape(shape, {dtype:"uint8"});
            const t = rgb([1,1,2,3]);
            const options = {layout:"NHWC"};
            const image = Image.fromTensor(t, options);
            function rejects(type, fn) {
                try { fn(); } catch (e) { if (e instanceof type) return; throw e; }
                throw Error("expected " + type.name);
            }
            for (const fn of [
                () => Image.fromTensor(), () => Image.fromTensor({}, options), () => Image.fromTensor(t), () => Image.fromTensor(t, {layout:"HWC"}),
                () => Image.fromTensor(Tensor.fromShape([1,1,2,3]), options),
                () => image.toTensor(null), () => image.toTensor({dtype:"int8"}),
                () => image.toTensor({layout:0}), () => image.toTensor({width:"2"}),
                () => image.toTensor({normalize:1}), () => image.toTensor({dtype:"uint8", normalize:true})
            ]) rejects(TypeError, fn);
            for (const shape of [[1,2,3],[0,1,2,3],[2,1,2,3],[1,1,2,4],[1,0,2,3],[1,1,0,3]])
                rejects(RangeError, () => Image.fromTensor(rgb(shape), options));
            for (const width of [0,-1,1.5,NaN,2**32])
                rejects(RangeError, () => image.toTensor({width}));
            rejects(RangeError, () => image.toTensor({width:2**32-1,height:2**32-1}));
        "#))?;
        Ok(())
    }
}
