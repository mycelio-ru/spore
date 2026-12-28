use super::{bytes::Bytes, codec, volume::native_file};
use crate::http::{HttpRequest, ReplyBody};
use boa_engine::{
    Context, JsData, JsError, JsNativeError, JsObject, JsResult, JsValue, NativeFunction, Source,
    class::Class, js_string, object::builtins::JsUint8Array,
};
use boa_gc::{Finalize, Trace};
use serde_json::json;
use spore_http::http::{HeaderMap, Response, StatusCode, header};

#[derive(Trace, Finalize, JsData)]
struct DecodeError;

fn input_error(message: String, ctx: &mut Context) -> JsError {
    let error = JsObject::from_proto_and_data(
        ctx.intrinsics().constructors().syntax_error().prototype(),
        DecodeError,
    );
    error
        .create_data_property_or_throw(js_string!("message"), js_string!(message), ctx)
        .expect("fresh decode error");
    JsError::from_opaque(error.into())
}

pub(crate) fn is_input_error(error: &JsError) -> bool {
    error
        .as_opaque()
        .and_then(JsValue::as_object)
        .is_some_and(|o| o.is::<DecodeError>())
}

fn fields(pairs: serde_json::Value, headers: bool, ctx: &mut Context) -> JsResult<JsValue> {
    let read = ctx
        .eval(Source::from_bytes(include_str!("http_fields.js")))?
        .as_callable()
        .unwrap();
    let pairs = JsValue::from_json(&pairs, ctx)?;
    read.call(&JsValue::undefined(), &[pairs, headers.into()], ctx)
}

pub(super) fn header_view(headers: &HeaderMap, ctx: &mut Context) -> JsResult<JsValue> {
    let pairs: Vec<_> = headers
        .iter()
        .map(|(name, value)| {
            let bytes = value.as_bytes();
            let text = std::str::from_utf8(bytes)
                .map(str::to_owned)
                .unwrap_or_else(|_| bytes.iter().copied().map(char::from).collect());
            (name.as_str(), text)
        })
        .collect();
    fields(json!(pairs), true, ctx)
}

pub(crate) fn request(req: HttpRequest, ctx: &mut Context) -> JsResult<JsValue> {
    let raw = req.uri.query().unwrap_or("");
    let query: Vec<_> = url::form_urlencoded::parse(raw.as_bytes()).collect();
    let object = JsObject::with_null_proto();
    for (name, value) in [
        ("method", req.method.as_str()),
        ("path", req.uri.path()),
        ("rawQuery", raw),
    ] {
        object.create_data_property_or_throw(js_string!(name), js_string!(value), ctx)?;
    }
    let params = JsObject::with_null_proto();
    for (name, value) in req.params {
        params.create_data_property_or_throw(js_string!(name), js_string!(value), ctx)?;
    }
    object.create_data_property_or_throw(js_string!("params"), params, ctx)?;
    object.create_data_property_or_throw(
        js_string!("headers"),
        header_view(&req.headers, ctx)?,
        ctx,
    )?;
    object.create_data_property_or_throw(
        js_string!("query"),
        fields(json!(query), false, ctx)?,
        ctx,
    )?;
    if ctx.get_data::<super::websocket::Pending>().is_some() {
        super::websocket::attach_upgrade(&object, ctx)?;
    }
    attach_body(&object, req.body, true, ctx)?;
    Ok(object.into())
}

pub(super) fn attach_body(
    object: &JsObject,
    data: Vec<u8>,
    incoming_request: bool,
    ctx: &mut Context,
) -> JsResult<()> {
    let bytes = Bytes::from(data);
    let body = Bytes::from_data(bytes.clone(), ctx)?;
    object.create_data_property_or_throw(js_string!("body"), body, ctx)?;
    let captured = (bytes, incoming_request);
    let text = NativeFunction::from_copy_closure_with_captures(
        |_, _, (bytes, incoming), ctx| {
            std::str::from_utf8(bytes.as_slice())
                .map(|s| js_string!(s).into())
                .map_err(|e| {
                    if *incoming {
                        input_error(e.to_string(), ctx)
                    } else {
                        JsNativeError::syntax().with_message(e.to_string()).into()
                    }
                })
        },
        captured.clone(),
    )
    .to_js_function(ctx.realm());
    let json = NativeFunction::from_copy_closure_with_captures(
        |_, _, (bytes, incoming), ctx| {
            codec::unmarshal(bytes.0.clone(), ctx).map_err(|e| {
                if *incoming {
                    input_error(e.to_string(), ctx)
                } else {
                    e
                }
            })
        },
        captured,
    )
    .to_js_function(ctx.realm());
    object.create_data_property_or_throw(js_string!("text"), text, ctx)?;
    object.create_data_property_or_throw(js_string!("json"), json, ctx)?;
    Ok(())
}

pub(crate) fn response(value: JsValue, ctx: &mut Context) -> JsResult<Response<ReplyBody>> {
    let invalid = |message: &str| JsNativeError::typ().with_message(message.to_owned());
    let obj = value
        .as_object()
        .filter(|o| o.is_ordinary() && !o.is_array())
        .ok_or_else(|| invalid("handler must return a response object"))?;
    let status = obj.get(js_string!("status"), ctx)?;
    let status = if status.is_undefined() {
        StatusCode::OK
    } else {
        let n = status
            .as_number()
            .filter(|n| n.fract() == 0. && (200.0..=599.0).contains(n))
            .ok_or_else(|| invalid("invalid HTTP status"))?;
        StatusCode::from_u16(n as u16).unwrap()
    };
    let mut headers = outgoing_headers(&obj, ctx)?;
    let body = match outgoing_body(&obj, ctx)? {
        Some((body, ty)) => {
            headers
                .entry(header::CONTENT_TYPE)
                .or_insert(header::HeaderValue::from_static(ty));
            body
        }
        None => ReplyBody::Bytes(Vec::new()),
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    Ok(response)
}

pub(super) fn outgoing_headers(obj: &JsObject, ctx: &mut Context) -> JsResult<HeaderMap> {
    let fields = obj.get(js_string!("headers"), ctx)?;
    crate::config::http::headers(if fields.is_undefined() {
        None
    } else {
        Some(codec::tree(&fields, ctx)?)
    })
    .map_err(|e| JsNativeError::typ().with_message(e.to_string()).into())
}

pub(super) fn outgoing_body(
    obj: &JsObject,
    ctx: &mut Context,
) -> JsResult<Option<(ReplyBody, &'static str)>> {
    let has_json = obj.has_own_property(js_string!("json"), ctx)?;
    let has_body = obj.has_own_property(js_string!("body"), ctx)?;
    if has_json && has_body {
        return Err(JsNativeError::typ()
            .with_message("specify only one of json or body")
            .into());
    }
    let encoded = if has_json {
        (
            ReplyBody::Bytes(codec::marshal(&obj.get(js_string!("json"), ctx)?, ctx)?),
            "application/json",
        )
    } else if has_body {
        let v = obj.get(js_string!("body"), ctx)?;
        if let Some(s) = v.as_string() {
            (
                ReplyBody::Bytes(
                    s.to_std_string()
                        .map_err(|_| JsNativeError::typ().with_message("invalid Unicode body"))?
                        .into_bytes(),
                ),
                "text/plain; charset=utf-8",
            )
        } else if let Ok(bytes) = Bytes::from_value(&v) {
            (
                ReplyBody::Bytes(bytes.as_slice().to_vec()),
                "application/octet-stream",
            )
        } else if let Some(view) = v
            .as_object()
            .and_then(|o| JsUint8Array::from_object(o).ok())
        {
            (
                ReplyBody::Bytes(crate::bindings::bytes::copy(view, ctx)?),
                "application/octet-stream",
            )
        } else {
            let (volume, path) = native_file(&v, "read", ctx)?;
            (ReplyBody::File(volume, path), "application/octet-stream")
        }
    } else {
        return Ok(None);
    };
    Ok(Some(encoded))
}
