use super::media::{self, Kind, Session};
use boa_engine::JsArgs;
use boa_engine::{
    Context, JsData, JsNativeError, JsResult, JsValue, NativeFunction,
    class::{Class, ClassBuilder},
    js_string,
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use std::rc::Rc;

#[derive(Trace, Finalize, JsData)]
pub(super) struct Recorder(#[unsafe_ignore_trace] pub(super) Rc<Session>);

fn session(this: &JsValue) -> JsResult<Rc<Session>> {
    this.as_object()
        .and_then(|o| o.downcast_ref::<Recorder>().map(|s| s.0.clone()))
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("expected Recorder")
                .into()
        })
}

impl Class for Recorder {
    const NAME: &'static str = "Recorder";
    const ATTRIBUTES: Attribute = Attribute::empty();
    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class
            .static_method(
                js_string!("builder"),
                0,
                NativeFunction::from_fn_ptr(|_, _, ctx| media::builder(Kind::Publish, ctx)),
            )
            .method(
                js_string!("record"),
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let frame = super::image::snapshot(args.get_or_undefined(0))
                        .map(Some)
                        .ok_or_else(|| JsNativeError::typ().with_message("expected Image").into());
                    media::operation(session(this), frame, ctx)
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
            .with_message("use Recorder.builder")
            .into())
    }
}
