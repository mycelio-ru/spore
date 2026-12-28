use super::image::{snapshot, wrap};
use crate::executor::fiber;
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsResult, JsValue, NativeFunction,
    class::{Class, ClassBuilder},
    js_string,
    object::ObjectInitializer,
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use image::Image;
use std::sync::Arc;

#[derive(Clone, Trace, Finalize, JsData)]
struct Crop {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl Class for Crop {
    const NAME: &'static str = "CropModifier";

    fn init(_: &mut ClassBuilder<'_>) -> JsResult<()> {
        Ok(())
    }

    fn data_constructor(_: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<Self> {
        let coordinate = |index, min| {
            args.get_or_undefined(index)
                .as_number()
                .filter(|n| n.fract() == 0.0 && (min..=u32::MAX as f64).contains(n))
                .map(|n| n as u32)
                .ok_or_else(|| {
                    JsNativeError::range().with_message("invalid crop coordinate or size")
                })
        };
        Ok(Self {
            x: coordinate(0, 0.0)?,
            y: coordinate(1, 0.0)?,
            width: coordinate(2, 1.0)?,
            height: coordinate(3, 1.0)?,
        })
    }
}

#[derive(Trace, Finalize, JsData)]
struct Builder(#[unsafe_ignore_trace] Option<Arc<Image>>);

fn builder(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(ObjectInitializer::with_native_data(Builder(None), ctx)
        .function(
            NativeFunction::from_fn_ptr(|this, args, _| {
                let frame = snapshot(args.get_or_undefined(0))
                    .ok_or_else(|| JsNativeError::typ().with_message("expected Image"))?;
                let object = this.as_object().ok_or_else(invalid_builder)?;
                object
                    .downcast_mut::<Builder>()
                    .ok_or_else(invalid_builder)?
                    .0 = Some(frame);
                Ok(this.clone())
            }),
            js_string!("setImage"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(|this, _, ctx| {
                let object = this.as_object().ok_or_else(invalid_builder)?;
                let builder = object
                    .downcast_ref::<Builder>()
                    .ok_or_else(invalid_builder)?;
                let frame = builder
                    .0
                    .clone()
                    .ok_or_else(|| JsNativeError::typ().with_message("setImage required"))?;
                Ok(Canvas::from_data(Canvas(Some(canvas::Canvas::new(frame))), ctx)?.into())
            }),
            js_string!("build"),
            0,
        )
        .build()
        .into())
}

fn invalid_builder() -> JsNativeError {
    JsNativeError::typ().with_message("expected Canvas builder")
}
fn invalid_canvas() -> JsNativeError {
    JsNativeError::typ().with_message("expected Canvas")
}

#[derive(Trace, Finalize, JsData)]
pub(super) struct Canvas(#[unsafe_ignore_trace] Option<canvas::Canvas>);

fn with_canvas<T>(
    this: &JsValue,
    f: impl FnOnce(&mut canvas::Canvas) -> anyhow::Result<T>,
) -> JsResult<T> {
    let object = this.as_object().ok_or_else(invalid_canvas)?;
    let mut canvas = object.downcast_mut::<Canvas>().ok_or_else(invalid_canvas)?;
    f(canvas.0.as_mut().ok_or_else(invalid_canvas)?).map_err(|error| {
        JsNativeError::range()
            .with_message(error.to_string())
            .into()
    })
}

fn draw<T: Send + 'static>(
    this: &JsValue,
    ctx: &Context,
    f: impl FnOnce(&mut canvas::Canvas) -> anyhow::Result<T> + Send + 'static,
) -> JsResult<T> {
    if !fiber::active() {
        return with_canvas(this, f);
    }
    let object = this.as_object().ok_or_else(invalid_canvas)?;
    // Move the frame without holding a Boa borrow or forcing a pixel copy on every draw.
    let mut canvas = object
        .downcast_mut::<Canvas>()
        .and_then(|mut slot| slot.0.take())
        .ok_or_else(invalid_canvas)?;
    let (canvas, result) = fiber::blocking(ctx, move || {
        let result = f(&mut canvas);
        (canvas, result)
    })?;
    object
        .downcast_mut::<Canvas>()
        .ok_or_else(invalid_canvas)?
        .0 = Some(canvas);
    result.map_err(|error| {
        JsNativeError::range()
            .with_message(error.to_string())
            .into()
    })
}

fn pixel(args: &[JsValue], index: usize) -> JsResult<u32> {
    args.get_or_undefined(index)
        .as_number()
        .filter(|v| (0.0..=u32::MAX as f64).contains(v))
        .map(|v| v.floor() as u32)
        .ok_or_else(|| {
            JsNativeError::range()
                .with_message("expected nonnegative pixel coordinate or size")
                .into()
        })
}

impl Class for Canvas {
    const NAME: &'static str = "Canvas";
    const ATTRIBUTES: Attribute = Attribute::empty();

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let crop = ClassBuilder::new::<Crop>(class.context()).build();
        class
            .static_property(
                js_string!("CropModifier"),
                crop.constructor(),
                Attribute::empty(),
            )
            .static_method(
                js_string!("builder"),
                0,
                NativeFunction::from_fn_ptr(builder),
            )
            .method(
                js_string!("addModifier"),
                1,
                NativeFunction::from_fn_ptr(|this, args, _| {
                    let crop = args
                        .get_or_undefined(0)
                        .as_object()
                        .and_then(|o| o.downcast_ref::<Crop>().map(|c| c.clone()))
                        .ok_or_else(|| {
                            JsNativeError::typ().with_message("expected CropModifier")
                        })?;
                    with_canvas(this, |canvas| {
                        canvas.crop(crop.x, crop.y, crop.width, crop.height)
                    })?;
                    Ok(this.clone())
                }),
            )
            .method(
                js_string!("getWidth"),
                0,
                NativeFunction::from_fn_ptr(|this, _, _| {
                    Ok(with_canvas(this, |canvas| Ok(canvas.width()))?.into())
                }),
            )
            .method(
                js_string!("getHeight"),
                0,
                NativeFunction::from_fn_ptr(|this, _, _| {
                    Ok(with_canvas(this, |canvas| Ok(canvas.height()))?.into())
                }),
            )
            .method(
                js_string!("addRectangle"),
                4,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let (x, y, w, h) = (
                        pixel(args, 0)?,
                        pixel(args, 1)?,
                        pixel(args, 2)?,
                        pixel(args, 3)?,
                    );
                    draw(this, ctx, move |canvas| canvas.rectangle(x, y, w, h))?;
                    Ok(this.clone())
                }),
            )
            .method(
                js_string!("addText"),
                3,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let (x, y) = (pixel(args, 0)?, pixel(args, 1)?);
                    let text = args
                        .get_or_undefined(2)
                        .as_string()
                        .ok_or_else(|| JsNativeError::typ().with_message("expected text string"))?
                        .to_std_string()
                        .map_err(|_| JsNativeError::typ().with_message("invalid Unicode text"))?;
                    draw(this, ctx, move |canvas| canvas.text(x, y, &text))?;
                    Ok(this.clone())
                }),
            )
            .method(
                js_string!("commit"),
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| {
                    wrap(draw(this, ctx, canvas::Canvas::commit)?, ctx)
                }),
            );
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ()
            .with_message("use Canvas.builder")
            .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use boa_engine::Source;

    #[test]
    fn commits_ordered_annotations_without_changing_shared_frames() -> JsResult<()> {
        let ctx = &mut Context::default();
        ctx.register_global_class::<super::super::image::Frame>()?;
        ctx.register_global_class::<Canvas>()?;
        let source = Arc::new(Image::from_rgb8(48, 32, vec![7; 48 * 32 * 3]).unwrap());
        let frame = wrap(source.clone(), ctx)?;
        ctx.register_global_property(js_string!("frame"), frame, Attribute::empty())?;
        let result = ctx.eval(Source::from_bytes(
            r#"
            const c = Canvas.builder().setImage(frame).build();
            const other = Canvas.builder().setImage(frame).build();
            c.addRectangle(2.9, 3.2, 36, 24).addModifier(new Canvas.CropModifier(2, 3, 36, 24));
            if (c.getWidth() !== 36 || c.getHeight() !== 24) throw Error("crop dimensions");
            const beforeText = c.commit();
            try { c.addRectangle(35, 23, 2, 2); throw Error("accepted invalid bounds"); }
            catch (e) { if (!(e instanceof RangeError)) throw e; }
            c.addText(3, 2, "Я");
            c.commit()
        "#,
        ))?;
        let annotated = snapshot(&result).unwrap();
        let outline = snapshot(&ctx.eval(Source::from_bytes("beforeText"))?).unwrap();
        assert_eq!((annotated.width(), annotated.height()), (36, 24));
        let mut glyph_pixels = 0;
        for y in 0..24 {
            for x in 0..36 {
                let i = (36 * y + x) * 3;
                let border = x == 0 || y == 0 || x == 35 || y == 23;
                let expected = if border { 255 } else { 7 };
                assert_eq!(outline.pixels()[i..i + 3], [expected; 3]);
                if annotated.pixels()[i] != expected {
                    assert!(x >= 3 && y >= 2 && !border);
                    glyph_pixels += 1;
                }
            }
        }
        assert!(glyph_pixels > 0);
        let untouched = snapshot(&ctx.eval(Source::from_bytes("other.commit()"))?).unwrap();
        assert!(Arc::ptr_eq(&source, &untouched));
        assert!(source.pixels().iter().all(|&value| value == 7));
        Ok(())
    }
}
