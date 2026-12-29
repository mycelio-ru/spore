use crate::bindings::{bytes::Bytes, image};
use boa_engine::{
    Context, JsNativeError, JsObject, JsResult, JsValue, js_string,
    object::builtins::{JsArray, JsUint8Array},
    property::PropertyKey,
};
use inference::llm::{Message, Part};

fn invalid(message: &'static str) -> boa_engine::JsError {
    JsNativeError::typ().with_message(message).into()
}

fn string(value: &JsValue) -> JsResult<String> {
    value
        .as_string()
        .and_then(|s| s.to_std_string().ok())
        .ok_or_else(|| invalid("expected chat string"))
}

// Read only own data properties so getters cannot change a snapshot mid-call.
pub(super) fn own(object: &JsObject, key: PropertyKey) -> JsResult<JsValue> {
    object
        .borrow()
        .properties()
        .get(&key)
        .filter(|d| d.enumerable() == Some(true))
        .and_then(|d| d.value().cloned())
        .ok_or_else(|| invalid("expected own enumerable chat data"))
}

fn array<T>(
    value: &JsValue,
    ctx: &mut Context,
    parse: fn(&JsValue, &mut Context) -> JsResult<T>,
) -> JsResult<Vec<T>> {
    let object = value
        .as_object()
        .ok_or_else(|| invalid("expected chat array"))?;
    let len = JsArray::from_object(object.clone())?.length(ctx)?;
    if len == 0 || object.own_property_keys(ctx)?.len() as u64 != len + 1 {
        return Err(invalid("expected dense nonempty chat array"));
    }
    (0..len)
        .map(|i| parse(&own(&object, PropertyKey::from(i as u32))?, ctx))
        .collect()
}

pub(super) fn record(value: &JsValue, ctx: &mut Context) -> JsResult<JsObject> {
    value
        .as_object()
        .filter(|o| {
            o.is_ordinary()
                && o.prototype()
                    .is_none_or(|p| p == ctx.intrinsics().constructors().object().prototype())
        })
        .ok_or_else(|| invalid("expected plain chat object"))
}

pub(crate) fn reply(value: &JsValue, ctx: &mut Context) -> JsResult<(Message, Option<String>)> {
    let obj = record(value, ctx)?;
    let call_id = match obj.own_property_keys(ctx)?.len() {
        1 => None,
        2 => Some(string(&own(&obj, js_string!("callId").into())?)?),
        _ => return Err(invalid("expected {message, callId?}")),
    };
    Ok((
        user_message(&own(&obj, js_string!("message").into())?, ctx)?,
        call_id,
    ))
}

pub(crate) fn user_message(content: &JsValue, ctx: &mut Context) -> JsResult<Message> {
    if content.as_object().is_some_and(|o| o.is_array()) {
        Ok(Message::UserParts(array(content, ctx, part)?))
    } else {
        Ok(Message::Text {
            role: "user".into(),
            content: string(content)?,
        })
    }
}

pub(super) fn messages(value: &JsValue, ctx: &mut Context) -> JsResult<Vec<Message>> {
    array(value, ctx, |value, ctx| {
        let obj = record(value, ctx)?;
        let count = obj.own_property_keys(ctx)?.len();
        let role = string(&own(&obj, js_string!("role").into())?)?;
        let content = own(&obj, js_string!("content").into())?;
        if role == "assistant" && count == 3 {
            let calls = own(&obj, js_string!("toolCalls").into())?;
            let calls = crate::bindings::codec::tree(&calls, ctx)?;
            if !calls
                .as_array()
                .is_some_and(|items| items.iter().all(serde_json::Value::is_object))
            {
                return Err(invalid("expected an array of tool calls"));
            }
            let calls = serde_json::from_value(calls).map_err(|_| invalid("invalid toolCalls"))?;
            return Ok(Message::Calls {
                content: if content.is_null() {
                    None
                } else {
                    Some(string(&content)?)
                },
                calls,
            });
        }
        if role == "tool" && count == 3 {
            return Ok(Message::Tool {
                id: string(&own(&obj, js_string!("toolCallId").into())?)?,
                content: string(&content)?,
            });
        }
        if count != 2 {
            return Err(invalid("expected role and content"));
        }
        if role == "user" {
            user_message(&content, ctx)
        } else {
            Ok(Message::Text {
                role,
                content: string(&content)?,
            })
        }
    })
}

fn part(value: &JsValue, ctx: &mut Context) -> JsResult<Part> {
    let obj = record(value, ctx)?;
    let kind = string(&own(&obj, js_string!("type").into())?)?;
    let count = obj.own_property_keys(ctx)?.len();
    if kind == "text" && count == 2 {
        return Ok(Part::Text(string(&own(&obj, js_string!("text").into())?)?));
    }
    if !matches!(kind.as_str(), "image" | "audio" | "video") {
        return Err(invalid("unknown content part"));
    }
    let data = own(&obj, js_string!("data").into())?;
    if let Some(frame) = image::snapshot(&data) {
        if kind != "image" || count != 2 {
            return Err(invalid("Image requires an image part without mimeType"));
        }
        let jpeg = crate::executor::fiber::blocking(ctx, move || frame.encode_jpeg())?
            .map_err(|e| JsNativeError::error().with_message(e.to_string()))?;
        return Ok(Part::Media {
            kind,
            mime_type: "image/jpeg".into(),
            data: jpeg.into(),
        });
    }
    if count != 3 {
        return Err(invalid("expected type, data and mimeType"));
    }
    let mime_type = string(&own(&obj, js_string!("mimeType").into())?)?;
    let data = if let Ok(bytes) = Bytes::from_value(&data) {
        bytes.0.clone()
    } else {
        let view = JsUint8Array::from_object(
            data.as_object()
                .ok_or_else(|| invalid("expected Bytes or Uint8Array"))?,
        )?;
        crate::bindings::bytes::copy(view, ctx)?.into()
    };
    Ok(Part::Media {
        kind,
        mime_type,
        data,
    })
}
