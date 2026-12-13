use super::media::{self, Kind, Session};
use boa_engine::{
    Context, JsData, JsNativeError, JsResult, JsValue, NativeFunction,
    class::{Class, ClassBuilder},
    js_string,
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use std::rc::Rc;

#[derive(Trace, Finalize, JsData)]
pub(super) struct Grabber(#[unsafe_ignore_trace] pub(super) Rc<Session>);

fn session(this: &JsValue) -> JsResult<Rc<Session>> {
    this.as_object()
        .and_then(|o| o.downcast_ref::<Grabber>().map(|s| s.0.clone()))
        .ok_or_else(|| JsNativeError::typ().with_message("expected Grabber").into())
}

impl Class for Grabber {
    const NAME: &'static str = "Grabber";
    const ATTRIBUTES: Attribute = Attribute::empty();
    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class
            .static_method(
                js_string!("builder"),
                0,
                NativeFunction::from_fn_ptr(|_, _, ctx| media::builder(Kind::Capture, ctx)),
            )
            .method(
                js_string!("grab"),
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| {
                    media::operation(session(this), Ok(None), ctx)
                }),
            )
            .method(
                js_string!("close"),
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| media::close(session(this), ctx)),
            );
        Ok(())
    }
    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ()
            .with_message("use Grabber.builder")
            .into())
    }
}
