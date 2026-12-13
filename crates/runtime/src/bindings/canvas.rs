use super::image::{snapshot, wrap};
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
                let region = Crop {
                    x: 0,
                    y: 0,
                    width: frame.width(),
                    height: frame.height(),
                };
                Ok(Canvas::from_data(Canvas { frame, region }, ctx)?.into())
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
pub(super) struct Canvas {
    #[unsafe_ignore_trace]
    frame: Arc<Image>,
    region: Crop,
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
                    let object = this.as_object().ok_or_else(invalid_canvas)?;
                    let mut canvas = object.downcast_mut::<Canvas>().ok_or_else(invalid_canvas)?;
                    let region = &mut canvas.region;
                    if crop.width > region.width
                        || crop.height > region.height
                        || crop.x > region.width - crop.width
                        || crop.y > region.height - crop.height
                    {
                        return Err(JsNativeError::range()
                            .with_message("crop outside image")
                            .into());
                    }
                    region.x += crop.x;
                    region.y += crop.y;
                    region.width = crop.width;
                    region.height = crop.height;
                    Ok(this.clone())
                }),
            )
            .method(
                js_string!("commit"),
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| {
                    let object = this.as_object().ok_or_else(invalid_canvas)?;
                    let canvas = object.downcast_ref::<Canvas>().ok_or_else(invalid_canvas)?;
                    let region = &canvas.region;
                    if region.width == canvas.frame.width()
                        && region.height == canvas.frame.height()
                    {
                        return wrap(canvas.frame.clone(), ctx);
                    }
                    let frame = canvas
                        .frame
                        .crop(region.x, region.y, region.width, region.height)
                        .map_err(|e| JsNativeError::range().with_message(e.to_string()))?;
                    wrap(Arc::new(frame), ctx)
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
