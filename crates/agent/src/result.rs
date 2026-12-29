use serde_json::{Value, json};

/// Accept a validated model.chat() reply. Tool calls belong to the next loop step.
pub fn final_reply(mut reply: Value, message_id: String) -> Option<Value> {
    let finish = reply["finishReason"].as_str()?;
    let message = &reply["message"];
    if matches!(finish, "" | "tool_calls" | "function_call")
        || message["role"] != "assistant"
        || !message["content"].is_string()
        || message.get("toolCalls").is_some()
        || (reply.get("json").is_some() && finish != "stop")
    {
        return None;
    }
    let mut result = json!({"finishReason":finish});
    let mut message = reply["message"].take();
    message["id"] = Value::String(message_id);
    result["message"] = message;
    if let Some(parsed) = reply.get_mut("json") {
        result["json"] = parsed.take();
    }
    Some(result)
}

pub enum Action {
    Finish(Value),
    Tools {
        content: Option<String>,
        calls: Vec<inference::llm::ToolCall>,
    },
}

impl Action {
    /// The adapter has already checked function names and argument schemas.
    pub fn from_reply(mut reply: Value) -> Option<Self> {
        if reply["message"]["role"] != "assistant" {
            return None;
        }
        match reply["finishReason"].as_str()? {
            "tool_calls" => {
                let message = &mut reply["message"];
                let content = message["content"].as_str().map(str::to_owned);
                let calls: Vec<inference::llm::ToolCall> =
                    serde_json::from_value(message.get_mut("toolCalls")?.take()).ok()?;
                (!calls.is_empty()).then_some(Self::Tools { content, calls })
            }
            "stop" | "length"
                if reply["message"]["content"].is_string()
                    && reply["message"].get("toolCalls").is_none() =>
            {
                Some(Self::Finish(reply))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_complete_function_requests_are_executable() {
        let mut reply = json!({"finishReason":"tool_calls","message":{"role":"assistant","content":null,
            "toolCalls":[{"id":"c","name":"read","arguments":{}}]}});
        assert!(matches!(
            Action::from_reply(reply.clone()),
            Some(Action::Tools { .. })
        ));
        reply["finishReason"] = json!("length");
        assert!(Action::from_reply(reply).is_none());
        assert!(matches!(
            Action::from_reply(
                json!({"finishReason":"length","message":{"role":"assistant","content":"partial"}})
            ),
            Some(Action::Finish(_))
        ));
    }
}
