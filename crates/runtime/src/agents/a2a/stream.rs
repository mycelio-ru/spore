use super::{Interface, Remote, SporeError, Value, error, id, invalid, read_json, response_result};
use spore_http::{ResponseStream, SseDecoder, body::Bytes, http::header};

pub(super) struct Stream {
    body: ResponseStream,
    request_id: String,
    decoder: SseDecoder,
    tail: Bytes,
    partial: std::collections::BTreeSet<String>,
}

impl Remote {
    pub(super) async fn open(
        &self,
        endpoint: &Interface,
        method: &str,
        request_id: &str,
        params: Value,
        active: &mut Option<Stream>,
    ) -> Result<Value, SporeError> {
        let response = self.rpc(endpoint, method, request_id, params, true).await?;
        let mime = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .unwrap_or("")
            .trim();
        if mime.eq_ignore_ascii_case("application/json") {
            // An RPC fault may arrive before the server opens the stream.
            response_result(read_json(response.into_body()).await?, method, request_id)?;
            return Err(invalid());
        }
        if !mime.eq_ignore_ascii_case("text/event-stream") {
            return Err(invalid());
        }
        let mut stream = Stream {
            body: response.into_body(),
            request_id: request_id.into(),
            decoder: SseDecoder::default(),
            tail: Bytes::new(),
            partial: Default::default(),
        };
        let first = stream.next().await?;
        if first.get("task").is_some() {
            *active = Some(stream);
        } else if method != "SendStreamingMessage" || first.get("message").is_none() {
            return Err(invalid());
        }
        Ok(first)
    }
}

impl Stream {
    async fn next(&mut self) -> Result<Value, SporeError> {
        loop {
            for (index, &byte) in self.tail.iter().enumerate() {
                if let Some(data) = self.decoder.push(byte) {
                    self.tail = self.tail.slice(index + 1..);
                    let rpc = serde_json::from_slice(&data).map_err(|_| invalid())?;
                    let result = response_result(rpc, "stream", &self.request_id)?;
                    if ["message", "task", "statusUpdate", "artifactUpdate"]
                        .iter()
                        .filter(|key| result.get(**key).is_some())
                        .count()
                        != 1
                    {
                        return Err(invalid());
                    }
                    return Ok(result);
                }
            }
            self.tail = self
                .body
                .chunk()
                .await
                .map_err(|_| error("A2A_TRANSPORT_ERROR"))?
                .ok_or_else(|| error("A2A_STREAM_INTERRUPTED"))?;
        }
    }

    pub(super) async fn update(&mut self, task: &mut Value) -> Result<(), SporeError> {
        let mut event = self.next().await?;
        let status = event.get("statusUpdate").is_some();
        let update = &mut event[if status {
            "statusUpdate"
        } else {
            "artifactUpdate"
        }];
        if update["taskId"] != task["id"] || update["contextId"] != task["contextId"] {
            return Err(invalid());
        }
        if status {
            if update["status"]["state"] == "TASK_STATE_COMPLETED" && !self.partial.is_empty() {
                // A missing final chunk requires an authoritative snapshot.
                return Err(error("A2A_STREAM_INTERRUPTED"));
            }
            task["status"] = update["status"].take();
            return Ok(());
        }
        let mut artifact = update["artifact"].take();
        let aid = id(&artifact["artifactId"])?;
        let append = match update.get("append") {
            Some(v) => v.as_bool().ok_or_else(invalid)?,
            None => false,
        };
        match update.get("lastChunk") {
            Some(Value::Bool(false)) => {
                self.partial.insert(aid.into());
            }
            Some(Value::Bool(true)) | None => {
                self.partial.remove(aid);
            }
            _ => return Err(invalid()),
        }
        let items = task
            .as_object_mut()
            .ok_or_else(invalid)?
            .entry("artifacts")
            .or_insert_with(|| Value::Array(vec![]))
            .as_array_mut()
            .ok_or_else(invalid)?;
        match items.iter_mut().find(|a| a["artifactId"] == aid) {
            Some(existing) if append => {
                existing["parts"]
                    .as_array_mut()
                    .ok_or_else(invalid)?
                    .append(artifact["parts"].as_array_mut().ok_or_else(invalid)?);
            }
            Some(existing) => *existing = artifact,
            None if append => return Err(invalid()),
            None => items.push(artifact),
        }
        Ok(())
    }
}
