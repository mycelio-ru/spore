use super::{snapshot, tensor_conversion::dimension};
use crate::bindings::tensor::wrap;
use boa_engine::{
    Context, JsArgs, JsNativeError, JsResult, JsValue, js_string, object::ObjectInitializer,
    property::Attribute,
};
use image::Image;
use tensor::{DType, Tensor, TensorError};

pub(super) fn to_tensor(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let image =
        snapshot(this).ok_or_else(|| JsNativeError::typ().with_message("expected Image"))?;
    let width = dimension(args.get_or_undefined(0).clone(), None)?;
    let height = dimension(args.get_or_undefined(1).clone(), None)?;
    let scale = (f64::from(width) / f64::from(image.width()))
        .min(f64::from(height) / f64::from(image.height()));
    let scaled = |n| (f64::from(n) * scale).round_ties_even().max(1.0) as usize;
    let (w, h) = (scaled(image.width()), scaled(image.height()));
    let (width, height) = (width as usize, height as usize);
    let (left, top) = ((width - w) / 2, (height - h) / 2);
    let result = crate::executor::fiber::blocking(ctx, move || {
        sample(&image, [width, height], [left, top, w, h])
    })?;
    let tensor = wrap(result, ctx)?;
    Ok(ObjectInitializer::new(ctx)
        .property(js_string!("tensor"), tensor, Attribute::all())
        .property(js_string!("scale"), scale, Attribute::all())
        .property(js_string!("left"), left, Attribute::all())
        .property(js_string!("top"), top, Attribute::all())
        .build()
        .into())
}

// Map output pixel centers to adjacent source pixels, replicating edges.
fn neighbors(i: usize, source: usize, target: usize) -> (usize, usize, f64) {
    let pos =
        ((i as f64 + 0.5) * source as f64 / target as f64 - 0.5).clamp(0.0, (source - 1) as f64);
    let first = pos as usize;
    (first, (first + 1).min(source - 1), pos - first as f64)
}

fn sample(
    image: &Image,
    [width, height]: [usize; 2],
    [left, top, w, h]: [usize; 4],
) -> Result<Tensor, TensorError> {
    let shape = [1, 3, height, width];
    let len = DType::Float32.element_count(&shape)?;
    let mut output = Vec::new();
    output.try_reserve_exact(len)?;
    output.resize(len, 114.0 / 255.0);
    let (sw, sh) = (image.width() as usize, image.height() as usize);
    let rgb = image.pixels();
    for y in 0..h {
        let (y0, y1, fy) = neighbors(y, sh, h);
        for x in 0..w {
            let (x0, x1, fx) = neighbors(x, sw, w);
            for c in 0..3 {
                let row = |sy| {
                    let a = f64::from(rgb[(sy * sw + x0) * 3 + c]);
                    let b = f64::from(rgb[(sy * sw + x1) * 3 + c]);
                    a + (b - a) * fx
                };
                let a = row(y0);
                let pixel = (a + (row(y1) - a) * fy).round() as f32;
                output[(c * height + top + y) * width + left + x] = pixel / 255.0;
            }
        }
    }
    Tensor::from_f32(&shape, output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::{image::Frame, tensor};
    use boa_engine::Source;

    #[test]
    fn letterbox_returns_geometry_and_bilinear_normalized_rgb_planes() -> JsResult<()> {
        let ctx = &mut Context::default();
        ctx.register_global_class::<Frame>()?;
        ctx.register_global_class::<tensor::Tensor>()?;
        ctx.eval(Source::from_bytes(
            r#"
            const rgb = Tensor.fromTypedArray(new Uint8Array([255,0,0, 0,0,255]), [1,1,2,3]);
            const frame = Image.fromTensor(rgb, {layout:"NHWC"});
            const {tensor, scale, left, top} = frame.toLetterboxTensor(4,5);
            if (scale !== 2 || left !== 0 || top !== 1 || tensor.dtype !== "float32" ||
                tensor.shape.join() !== "1,3,5,4") throw Error("letterbox geometry");
            const pixels = tensor.toTypedArray();
            const bands = [[255,191,64,0], [0,0,0,0], [0,64,191,255]];
            for (let c = 0; c < 3; c++) {
                for (let y = 0; y < 5; y++) {
                    for (let x = 0; x < 4; x++) {
                        const v = y === 1 || y === 2 ? bands[c][x] : 114;
                        if (Math.abs(pixels[c*20 + y*4 + x] - v/255) > 1e-6) throw Error("pixel");
                    }
                }
            }
            const portrait = Image.fromTensor(rgb.reshape([1,2,1,3]), {layout:"NHWC"});
            const p = portrait.toLetterboxTensor(5,4);
            if (p.left !== 1 || p.top !== 0 || p.scale !== 2) throw Error("portrait padding");
            const small = frame.toLetterboxTensor(1,1);
            if (small.scale !== 0.5 || small.tensor.toTypedArray()[0] !== Math.fround(128/255))
                throw Error("downsample");
            for (const [args, type] of [[[4], TypeError], [["4",5], TypeError], [[0,5], RangeError],
                    [[4,1.5], RangeError], [[2**32-1,2**32-1], RangeError]]) {
                try { frame.toLetterboxTensor(...args); }
                catch (e) { if (e instanceof type) continue; throw e; }
                throw Error("accepted invalid letterbox dimensions");
            }
        "#,
        ))?;
        Ok(())
    }
}
