use super::*;
use crate::{
    agents::artifacts::{Content, Input},
    bindings::{bytes::Bytes, codec, image, volume::named_file},
};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Default, Clone, Trace, Finalize, JsData)]
struct Draft {
    name: Option<String>,
    mime: Option<String>,
    file: Option<JsValue>,
    #[unsafe_ignore_trace]
    data: Option<(Arc<Vec<u8>>, &'static str)>,
    #[unsafe_ignore_trace]
    metadata: Option<Value>,
}

#[derive(Trace, Finalize, JsData)]
struct Built(Draft);

fn data(value: &JsValue, ctx: &mut Context) -> JsResult<(Arc<Vec<u8>>, &'static str)> {
    if let Some(s) = value.as_string() {
        let s = s
            .to_std_string()
            .map_err(|_| invalid("invalid Unicode string"))?;
        return Ok((Arc::new(s.into_bytes()), "text/plain"));
    }
    if let Some(frame) = image::snapshot(value) {
        let jpeg = crate::executor::fiber::blocking(ctx, move || frame.encode_jpeg())?
            .map_err(|_| invalid("cannot encode image"))?;
        return Ok((Arc::new(jpeg), "image/jpeg"));
    }
    if let Ok(bytes) = Bytes::from_value(value) {
        return Ok((bytes.0.clone(), "application/octet-stream"));
    }
    if let Some(bytes) = value
        .as_object()
        .and_then(|o| JsUint8Array::from_object(o).ok())
    {
        return Ok((
            Arc::new(crate::bindings::bytes::copy(bytes, ctx)?),
            "application/octet-stream",
        ));
    }
    Ok((Arc::new(codec::marshal(value, ctx)?), "application/json"))
}

fn build(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let draft = this
        .as_object()
        .and_then(|o| o.downcast_ref::<Draft>().map(|v| v.clone()))
        .ok_or_else(|| invalid("expected Artifact builder"))?;
    if draft.name.is_none() || draft.data.is_some() == draft.file.is_some() {
        return Err(invalid(
            "expected artifact name and exactly one of setData or setFile",
        ));
    }
    let obj = ObjectInitializer::with_native_data(Built(draft), ctx).build();
    obj.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(obj.into())
}

pub(super) fn builder(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let mut object = ObjectInitializer::with_native_data(Draft::default(), ctx);
    for method in [
        "setName",
        "setData",
        "setFile",
        "setMimeType",
        "setMetadata",
    ] {
        let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
            let obj = this
                .as_object()
                .ok_or_else(|| invalid("expected Artifact builder"))?;
            let draft = || {
                obj.downcast_mut::<Draft>()
                    .ok_or_else(|| invalid("expected Artifact builder"))
            };
            let value = args.get_or_undefined(0);
            match method {
                "setData" => draft()?.data = Some(data(value, ctx)?),
                "setFile" => {
                    named_file(value, "read", ctx)?;
                    draft()?.file = Some(value.clone());
                }
                "setMetadata" => {
                    let meta = codec::tree(value, ctx)?;
                    if !meta.is_object() {
                        return Err(invalid("expected metadata object"));
                    }
                    draft()?.metadata = Some(meta);
                }
                _ => {
                    let s = value
                        .as_string()
                        .and_then(|s| s.to_std_string().ok())
                        .filter(|s| crate::agents::artifacts::valid_label(s))
                        .ok_or_else(|| invalid("expected nonempty artifact name or MIME type"))?;
                    if method == "setName" {
                        draft()?.name = Some(s);
                    } else {
                        if !s.split_once('/').is_some_and(|(ty, sub)| {
                            !ty.is_empty() && !sub.is_empty() && !sub.contains('/')
                        }) {
                            return Err(invalid("expected MIME type"));
                        }
                        draft()?.mime = Some(s);
                    }
                }
            }
            Ok(this.clone())
        });
        object.function(set, js_string!(method), 1);
    }
    Ok(object
        .function(NativeFunction::from_fn_ptr(build), js_string!("build"), 0)
        .build()
        .into())
}

pub(super) fn create(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let source = collection_source(this)?;
    let obj = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| invalid("expected Artifact builder result"))?;
    let built = obj
        .downcast_ref::<Built>()
        .ok_or_else(|| invalid("expected Artifact builder result"))?;
    let draft = &built.0;
    let (content, mime) = if let Some(file) = &draft.file {
        let (id, volume, path) = named_file(file, "read", ctx)?;
        (Content::File(id, volume, path), "application/octet-stream")
    } else {
        let (bytes, mime) = draft.data.as_ref().unwrap();
        (Content::Bytes(bytes.clone()), *mime)
    };
    let input = Input {
        name: draft.name.clone().unwrap(),
        mime_type: draft.mime.clone().unwrap_or_else(|| mime.into()),
        metadata: draft.metadata.clone().unwrap_or_else(|| json!({})),
        content,
    };
    change(source, Change::Publish(input), ctx)
}

pub(super) fn update(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let v = handle(this)?;
    let (bytes, _) = data(args.get_or_undefined(0), ctx)?;
    revise(v, Content::Bytes(bytes), ctx)
}

pub(super) fn restore(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let v = handle(this)?;
    let Answer::File(file) = query(Target::Version(v.clone()), Query::Open, ctx)? else {
        unreachable!()
    };
    revise(v, Content::Restore(file), ctx)
}

fn revise(v: Arc<VersionData>, content: Content, ctx: &mut Context) -> JsResult<JsValue> {
    let input = Input {
        name: v.file.name.clone(),
        mime_type: v.file.mime_type.clone(),
        metadata: v.file.metadata.clone(),
        content,
    };
    change(Target::Version(v), Change::Publish(input), ctx)
}
