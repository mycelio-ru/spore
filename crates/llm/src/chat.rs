use crate::{
    Message, Model,
    contract::{Contract, Format},
    message::history,
};
use serde_json::{Value, json};
use spore_http::{
    NamedClient,
    http::{
        HeaderMap, HeaderValue, Method,
        header::{AUTHORIZATION, CONTENT_TYPE},
    },
};
use std::time::{Duration, SystemTime};

#[derive(Debug)]
pub enum ChatError {
    Input(&'static str),
    Failure(&'static str),
}

use ChatError::{Failure, Input};

fn prepare(
    model: &Model,
    messages: Vec<Message>,
    options: Value,
    stream: bool,
) -> Result<(Value, Contract), ChatError> {
    if messages.is_empty() {
        return Err(Input("expected nonempty messages"));
    }
    let mut body = json!({"model":model.name, "stream":stream});
    if let Some(enabled) = model.enable_thinking {
        body["enable_thinking"] = enabled.into();
    }
    if stream {
        body["stream_options"] = json!({"include_usage":true});
    }
    let contract = Contract::prepare(model, options, &mut body)?;
    body["messages"] = history(messages, model)?;
    Ok((body, contract))
}

#[cfg(test)]
fn decode(bytes: &[u8], contract: &Contract) -> Result<Value, ChatError> {
    let response = serde_json::from_slice(bytes).map_err(|_| Failure("MODEL_INVALID_RESPONSE"))?;
    complete(response, contract)
}

pub(super) fn complete(response: Value, contract: &Contract) -> Result<Value, ChatError> {
    let invalid = || Failure("MODEL_INVALID_RESPONSE");
    let choice = &response["choices"][0];
    let message = &choice["message"];
    if !message["refusal"].is_null() {
        return Err(Failure("MODEL_REFUSAL"));
    }
    if message["role"] != "assistant" || !message["function_call"].is_null() {
        return Err(invalid());
    }
    let finish = choice["finish_reason"]
        .as_str()
        .filter(|s| !s.is_empty() && *s != "function_call")
        .ok_or_else(invalid)?;
    let content = &message["content"];
    let mut result =
        json!({"message":{"role":"assistant","content":content},"finishReason":finish});
    if finish == "tool_calls" {
        if !(content.is_null() || content.is_string()) {
            return Err(invalid());
        }
        result["message"]["toolCalls"] = contract.calls(&message["tool_calls"])?;
    } else {
        if !(message["tool_calls"].is_null()
            || message["tool_calls"].as_array().is_some_and(Vec::is_empty))
        {
            return Err(invalid());
        }
        let content = content.as_str().ok_or_else(invalid)?;
        if !matches!(contract.format, Format::Text) {
            let parsed = serde_json::from_str::<Value>(content)
                .ok()
                .filter(|_| finish == "stop")
                .ok_or(Failure("MODEL_INVALID_JSON"))?;
            match &contract.format {
                Format::Object if !parsed.is_object() => return Err(Failure("MODEL_INVALID_JSON")),
                Format::Schema(validator) if !validator.is_valid(&parsed) => {
                    return Err(Failure("MODEL_SCHEMA_VIOLATION"));
                }
                _ => {}
            }
            result["json"] = parsed;
        }
    }
    let mut usage = Value::Null;
    accumulate(&mut usage, &response["usage"], false);
    if !usage.is_null() {
        result["usage"] = usage;
    }
    Ok(result)
}

fn transport(error: anyhow::Error) -> ChatError {
    Failure(if spore_http::is_timeout(&error) {
        "MODEL_TIMEOUT"
    } else {
        "MODEL_UNAVAILABLE"
    })
}

fn retry_after(headers: &HeaderMap) -> Duration {
    let Some(value) = headers.get("retry-after").and_then(|v| v.to_str().ok()) else {
        return Duration::ZERO;
    };
    if let Ok(seconds) = value.parse() {
        return Duration::from_secs(seconds);
    }
    httpdate::parse_http_date(value)
        .ok()
        .and_then(|date| date.duration_since(SystemTime::now()).ok())
        .unwrap_or_default()
}

fn accumulate(totals: &mut Value, usage: &Value, mark_missing: bool) {
    for (src, dst) in [
        ("prompt_tokens", "inputTokens"),
        ("completion_tokens", "outputTokens"),
        ("total_tokens", "totalTokens"),
    ] {
        if let Some(n) = usage[src].as_u64() {
            totals[dst] = totals[dst]
                .as_u64()
                .unwrap_or_default()
                .saturating_add(n)
                .into();
        } else if mark_missing {
            totals["incomplete"] = true.into();
        }
    }
}

impl Model {
    pub async fn chat(
        &self,
        client: &NamedClient,
        messages: Vec<Message>,
        options: Value,
    ) -> Result<Value, ChatError> {
        self.generate(client, messages, options, self.stream, async |_| Ok(()))
            .await
    }

    pub async fn generate(
        &self,
        client: &NamedClient,
        messages: Vec<Message>,
        options: Value,
        stream: bool,
        text: impl AsyncFnMut(String) -> Result<(), ChatError>,
    ) -> Result<Value, ChatError> {
        self.generate_checked(client, messages, options, stream, text, || true)
            .await
    }

    pub async fn generate_checked(
        &self,
        client: &NamedClient,
        messages: Vec<Message>,
        options: Value,
        stream: bool,
        mut text: impl AsyncFnMut(String) -> Result<(), ChatError>,
        allowed: impl Fn() -> bool,
    ) -> Result<Value, ChatError> {
        let (body, contract) = prepare(self, messages, options, stream)?;
        let (mut result, totals) = self
            .post(
                client,
                body,
                stream,
                &mut text,
                |response| complete(response, &contract),
                allowed,
            )
            .await?;
        if let Some(totals) = totals {
            result["usage"] = totals;
        }
        if !stream
            && let Some(s) = result["message"]["content"]
                .as_str()
                .filter(|s| !s.is_empty())
        {
            text(s.to_owned()).await?;
        }
        Ok(result)
    }

    pub(crate) async fn post<T>(
        &self,
        client: &NamedClient,
        body: Value,
        stream: bool,
        mut text: impl AsyncFnMut(String) -> Result<(), ChatError>,
        decode: impl Fn(Value) -> Result<T, ChatError>,
        allowed: impl Fn() -> bool,
    ) -> Result<(T, Option<Value>), ChatError> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if let Some(key) = &self.authorization {
            headers.insert(AUTHORIZATION, key.clone());
        }
        let bytes = spore_http::body::Bytes::from(body.to_string());
        drop(body);
        let _admitted = self
            .admitted
            .try_acquire()
            .map_err(|_| Failure("MODEL_QUEUE_FULL"))?;
        let _active = self
            .active
            .acquire()
            .await
            .expect("model semaphore never closes");
        let mut backoff = self.retry.backoff_ms;
        let mut totals = Value::Null;
        let mut attempt = 1;
        loop {
            if !allowed() {
                return Err(Failure("ACCESS_DENIED"));
            }
            let mut published = false;
            let mut wait = Duration::ZERO;
            let mut usage = Value::Null;
            let result = async {
                let response = client
                    .request_stream(
                        Method::POST,
                        self.endpoint.as_str(),
                        &[],
                        headers.clone(),
                        Some((bytes.clone().into(), "application/json")),
                    )
                    .await
                    .map_err(transport)?;
                wait = retry_after(response.headers());
                match response.status().as_u16() {
                    200..=299 => (),
                    401 | 403 => return Err(Failure("MODEL_AUTH_FAILED")),
                    404 => return Err(Failure("MODEL_NOT_FOUND")),
                    408 | 504 => return Err(Failure("MODEL_TIMEOUT")),
                    429 => return Err(Failure("MODEL_RATE_LIMIT")),
                    500..=599 => return Err(Failure("MODEL_UNAVAILABLE")),
                    _ => return Err(Failure("MODEL_REQUEST_FAILED")),
                }
                let response = if stream {
                    crate::stream::read(response.into_body(), &mut usage, async |fragment| {
                        published = true;
                        text(fragment).await
                    })
                    .await?
                } else {
                    let bytes = response.into_body().collect().await.map_err(transport)?;
                    serde_json::from_slice(&bytes).map_err(|_| Failure("MODEL_INVALID_RESPONSE"))?
                };
                if !stream && self.retry.max_attempts > 1 {
                    usage = response["usage"].clone();
                }
                decode(response)
            }
            .await;
            if attempt > 1 || result.is_err() {
                accumulate(&mut totals, &usage, true);
            }
            match result {
                Ok(result) => return Ok((result, (attempt > 1).then_some(totals))),
                Err(error)
                    if published
                        || attempt == self.retry.max_attempts
                        || !matches!(
                            error,
                            Failure(
                                "MODEL_TIMEOUT"
                                    | "MODEL_RATE_LIMIT"
                                    | "MODEL_UNAVAILABLE"
                                    | "MODEL_STREAM_INTERRUPTED"
                                    | "MODEL_INVALID_RESPONSE"
                            )
                        )
                        || wait > Duration::from_millis(self.retry.max_backoff_ms.into()) =>
                {
                    return Err(error);
                }
                Err(_) => {
                    attempt += 1;
                    let jitter = fastrand::u32(backoff / 2..=backoff);
                    tokio::time::sleep(wait.max(Duration::from_millis(jitter.into()))).await;
                    backoff = backoff.saturating_mul(2).min(self.retry.max_backoff_ms);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinking_is_opt_in_for_both_chat_transports() {
        for enabled in [None, Some(false), Some(true)] {
            let mut config = json!({"model":"chat","base_url":"https://example.invalid/v1/"});
            if let Some(flag) = enabled {
                config["enable_thinking"] = json!(flag);
            }
            let model = serde_json::from_value::<crate::Declaration>(config)
                .unwrap()
                .resolve(&Default::default(), None)
                .unwrap();
            for stream in [false, true] {
                let input = Message::Text {
                    role: "user".into(),
                    content: "hello".into(),
                };
                let (body, _) = prepare(&model, vec![input], json!({}), stream).unwrap();
                assert_eq!(
                    body.get("enable_thinking"),
                    enabled.map(Value::Bool).as_ref()
                );
            }
        }
    }

    #[test]
    fn rejects_incomplete_json_even_when_parseable() {
        let data = br#"{"choices":[{"message":{"role":"assistant","content":"{}"},"finish_reason":"length"}]}"#;
        let mut contract = Contract::default();
        contract.format = Format::Object;
        assert!(matches!(
            decode(data, &contract),
            Err(Failure("MODEL_INVALID_JSON"))
        ));
        let result = decode(data, &Contract::default()).unwrap();
        assert_eq!(result["finishReason"], "length");
        assert!(result.get("usage").is_none());
        for malformed in [b"invalid".as_slice(), b"{}", br#"{"choices":[]}"#] {
            assert!(matches!(
                decode(malformed, &Contract::default()),
                Err(Failure("MODEL_INVALID_RESPONSE"))
            ));
        }
    }
}
