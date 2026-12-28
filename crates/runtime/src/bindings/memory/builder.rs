use super::*;
use serde_json::{Value, json};

#[derive(Trace, Finalize, JsData)]
struct Builder(#[unsafe_ignore_trace] Value);

#[derive(Trace, Finalize, JsData)]
struct Draft(#[unsafe_ignore_trace] Value);

pub(super) fn data(value: &JsValue) -> JsResult<Value> {
    value
        .as_object()
        .and_then(|o| o.downcast_ref::<Draft>().map(|d| d.0.clone()))
        .ok_or_else(|| invalid("expected a built memory entry"))
}

fn build(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let obj = this
        .as_object()
        .ok_or_else(|| invalid("expected MemoryEntry builder"))?;
    let draft = obj
        .downcast_ref::<Builder>()
        .ok_or_else(|| invalid("expected MemoryEntry builder"))?;
    if draft.0.get("content").is_none() {
        return Err(invalid("memory entry requires content"));
    }
    let built = ObjectInitializer::with_native_data(Draft(draft.0.clone()), ctx).build();
    built.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(built.into())
}

pub(super) fn builder(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let mut object = ObjectInitializer::with_native_data(Builder(json!({})), ctx);
    for (name, field) in [
        ("setContent", "content"),
        ("setMessageId", "messageId"),
        ("setArtifacts", "artifacts"),
        ("setKey", "key"),
        ("setKind", "kind"),
        ("setTags", "tags"),
        ("setMetadata", "metadata"),
        ("setImportance", "importance"),
        ("setExpiresAt", "expiresAt"),
    ] {
        let setter = NativeFunction::from_copy_closure(move |this, args, ctx| {
            let obj = this
                .as_object()
                .ok_or_else(|| invalid("expected MemoryEntry builder"))?;
            let arg = args.get_or_undefined(0);
            let value = if field == "artifacts" {
                Value::Array(
                    crate::bindings::task::artifact::inputs(arg, ctx)?
                        .iter()
                        .map(|v| v.reference())
                        .collect(),
                )
            } else {
                crate::bindings::tree(arg, ctx)?
            };
            let valid = match field {
                "messageId" => value
                    .as_str()
                    .and_then(|s| s.strip_prefix('m'))
                    .is_some_and(|id| !id.is_empty()),
                "key" | "kind" => value.as_str().is_some_and(|s| !s.trim().is_empty()),
                "tags" => value
                    .as_array()
                    .is_some_and(|tags| tags.iter().all(Value::is_string)),
                "metadata" => value.is_object(),
                "importance" => value.is_number(),
                "expiresAt" => value.as_f64().is_some_and(|v| {
                    v.fract() == 0.0 && (0.0..=8_640_000_000_000_000.0).contains(&v)
                }),
                _ => true,
            };
            if !valid {
                return Err(JsNativeError::typ()
                    .with_message(format!("invalid MemoryEntry.{name} argument"))
                    .into());
            }
            let mut draft = obj
                .downcast_mut::<Builder>()
                .ok_or_else(|| invalid("expected MemoryEntry builder"))?;
            draft.0[field] = if field == "expiresAt" {
                json!(value.as_f64().unwrap() as i64)
            } else {
                value
            };
            Ok(this.clone())
        });
        object.function(setter, js_string!(name), 1);
    }
    Ok(object
        .function(NativeFunction::from_fn_ptr(build), js_string!("build"), 0)
        .build()
        .into())
}
