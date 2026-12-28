use crate::ChatError::{self, Failure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const INVALID: ChatError = Failure("MODEL_INVALID_RESPONSE");
pub(super) const INTERRUPTED: ChatError = Failure("MODEL_STREAM_INTERRUPTED");

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct Generation {
    text: String,
    calls: BTreeMap<u64, Call>,
    finish: Option<String>,
    usage: Value,
}

#[derive(Deserialize)]
struct Chunk {
    choices: Vec<Choice>,
    usage: Option<Value>,
}

#[derive(Deserialize)]
struct Choice {
    index: u64,
    delta: Delta,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct Delta {
    role: Option<String>,
    content: Option<String>,
    refusal: Option<String>,
    tool_calls: Option<Vec<CallDelta>>,
    function_call: Option<Value>,
}

#[derive(Deserialize)]
struct CallDelta {
    index: u64,
    id: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    function: Option<Function>,
}

#[derive(Deserialize)]
struct Function {
    name: Option<String>,
    arguments: Option<String>,
}

impl Generation {
    fn apply(&mut self, data: &[u8]) -> Result<Option<String>, ChatError> {
        let chunk: Chunk = serde_json::from_slice(data).map_err(|_| INVALID)?;
        if let Some(usage) = chunk.usage {
            self.usage = usage;
        }
        let Some(choice) = chunk.choices.into_iter().find(|c| c.index == 0) else {
            return Ok(None);
        };
        let delta = choice.delta;
        if self.finish.is_some()
            || delta.role.is_some_and(|s| s != "assistant")
            || delta.function_call.is_some()
        {
            return Err(INVALID);
        }
        if delta.refusal.is_some() {
            return Err(Failure("MODEL_REFUSAL"));
        }
        for part in delta.tool_calls.unwrap_or_default() {
            if part.kind.is_some_and(|kind| kind != "function") {
                return Err(INVALID);
            }
            let call = self.calls.entry(part.index).or_default();
            if let Some(id) = part.id {
                if !call.id.is_empty() && call.id != id {
                    return Err(INVALID);
                }
                call.id = id;
            }
            if let Some(f) = part.function {
                if let Some(name) = f.name {
                    call.name.push_str(&name);
                }
                if let Some(args) = f.arguments {
                    call.arguments.push_str(&args);
                }
            }
        }
        self.finish = choice.finish_reason;
        let text = delta.content.filter(|s| !s.is_empty());
        if let Some(s) = &text {
            self.text.push_str(s);
        }
        Ok(text)
    }

    fn complete(self) -> Result<Value, ChatError> {
        let finish = self.finish.ok_or(INTERRUPTED)?;
        let mut message = json!({"role":"assistant","content":self.text});
        if !self.calls.is_empty() {
            if self.text.is_empty() {
                message["content"] = Value::Null;
            }
            let mut calls = Vec::new();
            for (index, call) in self.calls {
                if index != calls.len() as u64 {
                    return Err(INVALID);
                }
                calls.push(
                    json!({"index":index,"id":call.id,"type":"function","function":{
                        "name":call.name,"arguments":call.arguments
                    }}),
                );
            }
            message["tool_calls"] = Value::Array(calls);
        }
        Ok(json!({"choices":[{"message":message,"finish_reason":finish}],"usage":self.usage}))
    }
}

pub(super) async fn read(
    mut body: spore_http::ResponseStream,
    usage: &mut Value,
    mut text: impl AsyncFnMut(String) -> Result<(), ChatError>,
) -> Result<Value, ChatError> {
    let mut events = spore_http::SseDecoder::default();
    let mut generation = Generation::default();
    while let Some(chunk) = body.chunk().await.map_err(|error| {
        if spore_http::is_timeout(&error) {
            Failure("MODEL_TIMEOUT")
        } else {
            INTERRUPTED
        }
    })? {
        for &byte in &chunk {
            let Some(data) = events.push(byte) else {
                continue;
            };
            if data == b"[DONE]" {
                generation.usage = usage.clone();
                return generation.complete();
            }
            let fragment = generation.apply(&data);
            if !generation.usage.is_null() {
                *usage = generation.usage.take();
            }
            if let Some(fragment) = fragment? {
                text(fragment).await?;
            }
        }
    }
    Err(INTERRUPTED)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_json_and_final_usage_match_non_streaming_result() {
        use crate::{
            chat::complete,
            contract::{Contract, Format},
        };
        let mut contract = Contract::default();
        contract.format = Format::Object;
        let mut response = Generation::default();
        let mut text = String::new();
        for (part, finish) in [(r#"{"cou"#, Value::Null), (r#"nt":3}"#, json!("stop"))] {
            let data =
                json!({"choices":[{"index":0,"delta":{"content":part},"finish_reason":finish}]});
            text.push_str(
                &response
                    .apply(data.to_string().as_bytes())
                    .unwrap()
                    .unwrap(),
            );
        }
        let usage = json!({"prompt_tokens":4,"completion_tokens":2,"total_tokens":6});
        let last = json!({"choices":[],"usage":usage});
        assert!(
            response
                .apply(last.to_string().as_bytes())
                .unwrap()
                .is_none()
        );
        let whole = json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":r#"{"count":3}"#}}],"usage":usage});
        let result = complete(response.complete().unwrap(), &contract).unwrap();
        assert_eq!(result, complete(whole, &contract).unwrap());
        assert_eq!(result["message"]["content"], text);
        assert_eq!(result["json"]["count"], 3);
        assert_eq!(result["usage"]["totalTokens"], 6);
    }

    #[test]
    fn interleaved_calls_assemble_by_index_before_validation() {
        let mut response = Generation::default();
        for calls in [
            json!([{"index":1,"id":"b","function":{"name":"two","arguments":"{"}},
                   {"index":0,"id":"a","function":{"name":"one","arguments":"{\"a\":"}}]),
            json!([{"index":0,"function":{"arguments":"1}"}},{"index":1,"function":{"arguments":"}"}}]),
        ] {
            let data = json!({"choices":[{"index":0,"delta":{"tool_calls":calls}}]});
            assert!(
                response
                    .apply(data.to_string().as_bytes())
                    .unwrap()
                    .is_none()
            );
        }
        response
            .apply(br#"{"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#)
            .unwrap();
        let result = response.complete().unwrap();
        let message = &result["choices"][0]["message"];
        assert!(message["content"].is_null());
        assert_eq!(
            message["tool_calls"][0]["function"]["arguments"],
            r#"{"a":1}"#
        );
        assert_eq!(message["tool_calls"][1]["id"], "b");
        assert_eq!(message["tool_calls"][1]["function"]["arguments"], "{}");
        assert!(Generation::default().complete().is_err());
    }
}
