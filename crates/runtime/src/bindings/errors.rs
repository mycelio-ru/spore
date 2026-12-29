use crate::errors::SporeError;
use agent::registry::errors::{CLASSES, class_for};
use boa_engine::{Context, JsData, JsError, JsObject, JsResult, JsValue, Source, js_string};
use boa_gc::{Finalize, Trace};

pub(crate) fn register(ctx: &mut Context, channel: bool) -> JsResult<()> {
    static NAMES: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    let names = NAMES.get_or_init(|| {
        CLASSES
            .iter()
            .filter(|(_, name, _)| !matches!(*name, "ChannelClosedError" | "AccessDeniedError"))
            .map(|&(_, name, parent)| (name.to_owned(), parent.journal_name().into()))
            .collect::<serde_json::Map<_, _>>()
            .into()
    });
    let classes = JsValue::from_json(names, ctx)?;
    ctx.eval(Source::from_bytes(include_str!("errors.js")))?
        .as_callable()
        .expect("error registration function")
        .call(&JsValue::undefined(), &[channel.into(), classes], ctx)?;
    Ok(())
}

// JS properties are diagnostic only. Never derive retry permission from a thrown value.
#[derive(Trace, Finalize, JsData)]
struct NativeError(#[unsafe_ignore_trace] SporeError);

pub(crate) fn original(error: &JsError) -> Option<SporeError> {
    let object = error.as_opaque()?.as_object()?;
    Some(object.downcast_ref::<NativeError>()?.0.clone())
}

impl SporeError {
    pub(super) fn object(
        self,
        ctx: &mut Context,
        extra: impl IntoIterator<Item = (&'static str, JsValue)>,
    ) -> JsResult<JsObject> {
        let name = class_for(&self.code).map_or(self.class, |(name, _)| name);
        let class = ctx.global_object().get(js_string!(name), ctx)?;
        let prototype = class
            .as_object()
            .ok_or_else(|| boa_engine::JsNativeError::error().with_message(self.message.clone()))?
            .get(js_string!("prototype"), ctx)?;
        let details = JsValue::from_json(&self.details, ctx)?;
        let cause = self
            .cause
            .as_deref()
            .cloned()
            .map(|e| e.object(ctx, []))
            .transpose()?;
        let fields = [
            ("name", js_string!(name).into()),
            ("code", js_string!(self.code.as_ref()).into()),
            ("message", js_string!(self.message.as_str()).into()),
            ("source", js_string!(self.source.as_ref()).into()),
            ("retryable", self.retryable.into()),
            ("details", details),
        ];
        let object = JsObject::from_proto_and_data(prototype.as_object(), NativeError(self));
        for (key, value) in fields.into_iter().chain(extra) {
            object.create_data_property_or_throw(js_string!(key), value, ctx)?;
        }
        if let Some(cause) = cause {
            object.create_data_property_or_throw(js_string!("cause"), cause, ctx)?;
        }
        Ok(object)
    }

    pub fn into_js(self, ctx: &mut Context) -> JsError {
        self.with_fields(ctx, [])
    }

    pub(super) fn with_fields(
        self,
        ctx: &mut Context,
        fields: impl IntoIterator<Item = (&'static str, JsValue)>,
    ) -> JsError {
        match self.object(ctx, fields) {
            Ok(object) => JsError::from_opaque(object.into()),
            Err(error) => error,
        }
    }
}
