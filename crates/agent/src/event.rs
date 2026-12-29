use serde::Serialize;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Metadata {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub timestamp: u64,
    pub agent_id: String,
    pub context_id: String,
    pub task_id: String,
}

#[derive(Serialize, serde::Deserialize)]
pub struct Event {
    pub meta: Metadata,
    #[serde(with = "crate::json_field")]
    pub data: Value,
    pub attachments: Vec<(String, Arc<Vec<u8>>)>,
}

impl Event {
    pub fn input(message: &inference::llm::Message, meta: Metadata) -> Self {
        let mut attachments = Vec::new();
        let content = match message {
            inference::llm::Message::Text { content, .. } => json!(content),
            inference::llm::Message::UserParts(parts) => Value::Array(
                parts
                    .iter()
                    .map(|part| match part {
                        inference::llm::Part::Text(text) => json!({"type":"text","text":text}),
                        inference::llm::Part::Media {
                            kind,
                            mime_type,
                            data,
                        } => {
                            let field = format!("attachment{}", attachments.len());
                            attachments.push((field.clone(), data.clone()));
                            json!({"type":kind,"mimeType":mime_type,"field":field})
                        }
                    })
                    .collect(),
            ),
            _ => unreachable!("task builder accepts only user input"),
        };
        let data = json!({"message":{"id":format!("m{}",meta.id),"role":"user","content":content}});
        Self {
            meta,
            data,
            attachments,
        }
    }
}

pub fn reserved(name: &str) -> bool {
    matches!(
        name,
        "status"
            | "message"
            | "a2aSend"
            | "a2aStatus"
            | "modelStart"
            | "usage"
            | "limitWarning"
            | "limitReached"
            | "contextWarning"
            | "contextCompacting"
            | "contextCompacted"
            | "contextOverflow"
            | "delta"
            | "recoveryStarted"
            | "recovered"
            | "recoveryFailed"
            | "toolResultUnknown"
            | "toolDenied"
            | "toolCall"
            | "toolResult"
            | "skillActivated"
            | "skillDeactivated"
            | "skillFailed"
            | "skillCreated"
            | "skillUpdated"
            | "stateChange"
            | "artifact"
            | "subagentCreated"
            | "delegate"
            | "subagentStarted"
            | "subagentFinished"
            | "authRequired"
            | "inputRequired"
            | "approvalRequired"
            | "approvalGranted"
            | "approvalRejected"
            | "approvalExpired"
            | "error"
            | "retry"
            | "final"
    )
}
