use boa_engine::{
    Context, JsData, JsValue, js_string, object::ObjectInitializer, property::Attribute,
};
use boa_gc::{Finalize, Trace};
use image::Image;
use std::sync::Arc;

#[derive(Trace, Finalize, JsData)]
struct Frame(#[unsafe_ignore_trace] Arc<Image>); // Image owns only Rust pixel data.

pub(crate) fn snapshot(value: &JsValue) -> Option<Arc<Image>> {
    value
        .as_object()?
        .downcast_ref::<Frame>()
        .map(|frame| Arc::clone(&frame.0))
}

pub(crate) fn wrap(frame: Arc<Image>, ctx: &mut Context) -> JsValue {
    let (width, height) = (frame.width(), frame.height());
    ObjectInitializer::with_native_data(Frame(frame), ctx)
        .property(js_string!("width"), width, Attribute::ENUMERABLE)
        .property(js_string!("height"), height, Attribute::ENUMERABLE)
        .property(
            js_string!("format"),
            js_string!(Image::FORMAT),
            Attribute::ENUMERABLE,
        )
        .build()
        .into()
}
