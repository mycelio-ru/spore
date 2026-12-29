use crate::llm::{Capabilities, ChatError, Feature, Model};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};

use ChatError::{Failure, Input};

#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Map<String, Value>,
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub enum Message {
    Calls {
        content: Option<String>,
        calls: Vec<ToolCall>,
    },
    Tool {
        id: String,
        content: String,
    },
    Text {
        role: String,
        content: String,
    },
    UserParts(Vec<Part>),
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub enum Part {
    Text(String),
    Media {
        kind: String,
        mime_type: String,
        data: Arc<Vec<u8>>,
    },
}

pub(crate) fn history(messages: Vec<Message>, model: &Model) -> Result<Value, ChatError> {
    let mut pending = BTreeSet::new();
    let mut result = Vec::new();
    for message in messages {
        if !pending.is_empty() && !matches!(message, Message::Tool { .. }) {
            return Err(Input("missing tool results"));
        }
        let encoded = match message {
            Message::Calls { content, calls } => {
                model.require(Feature::Tools)?;
                if calls.is_empty() {
                    return Err(Input("empty toolCalls"));
                }
                let mut wire = Vec::new();
                for call in calls {
                    if call.id.trim().is_empty() || !pending.insert(call.id.clone()) {
                        return Err(Input("empty or duplicate tool call id"));
                    }
                    crate::llm::contract::name(&call.name)?;
                    wire.push(json!({"id":call.id,"type":"function","function":{
                        "name":call.name,"arguments":Value::Object(call.arguments).to_string()
                    }}));
                }
                json!({"role":"assistant","content":content,"tool_calls":wire})
            }
            Message::Tool { id, content } => {
                if !pending.remove(&id) {
                    return Err(Input("unexpected toolCallId"));
                }
                json!({"role":"tool","content":content,"tool_call_id":id})
            }
            Message::Text { role, content } => match role.as_str() {
                "user" | "system" | "assistant" => json!({"role":role, "content":content}),
                _ => return Err(Input("invalid chat role")),
            },
            Message::UserParts(parts) => {
                if parts.is_empty() {
                    return Err(Input("expected nonempty content"));
                }
                let content = parts
                    .into_iter()
                    .map(|part| part.encode(model))
                    .collect::<Result<Vec<_>, _>>()?;
                json!({"role":"user","content":content})
            }
        };
        result.push(encoded);
    }
    if !pending.is_empty() {
        return Err(Input("missing tool results"));
    }
    Ok(Value::Array(result))
}

impl Part {
    fn encode(self, model: &Model) -> Result<Value, ChatError> {
        let (kind, mime_type, data) = match self {
            Self::Text(text) => return Ok(json!({"type":"text","text":text})),
            Self::Media {
                kind,
                mime_type,
                data,
            } => (kind, mime_type, data),
        };
        if data.is_empty() {
            return Err(Input("empty media data"));
        }
        let feature = match (kind.as_str(), mime_type.as_str()) {
            ("image", "image/jpeg" | "image/png" | "image/webp") => Feature::Vision,
            ("audio", "audio/wav" | "audio/mpeg") => Feature::Audio,
            ("video", "video/mp4") => Feature::Video,
            _ => return Err(Failure("MODEL_UNSUPPORTED")),
        };
        model.require(feature)?;
        let encoded = STANDARD.encode(data.as_slice());
        Ok(match feature {
            Feature::Audio => {
                let format = if mime_type == "audio/wav" {
                    "wav"
                } else {
                    "mp3"
                };
                json!({"type":"input_audio","input_audio":{"data":encoded,"format":format}})
            }
            _ => {
                let field = format!("{kind}_url");
                json!({"type":field, (field.clone()):{"url":format!("data:{mime_type};base64,{encoded}")}})
            }
        })
    }
}

impl Model {
    pub(crate) fn require(&self, feature: Feature) -> Result<(), ChatError> {
        self.capabilities
            .check(
                &[feature],
                &Capabilities::default(),
                &Capabilities::default(),
            )
            .map_err(|_| Failure("MODEL_UNSUPPORTED"))
    }
}
