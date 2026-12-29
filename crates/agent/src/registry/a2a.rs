pub mod files;
mod server;
pub use server::Subscription;
mod stream;

use super::{
    Registry,
    artifacts::Input,
    events::{Command, RegisteredTask},
    limits::Step,
    runner::Turn,
    store::{Record, Scope},
};
use crate::Status;
use crate::{registry::errors::AgentError, tools::next_id};
use http::{
    NamedClient, ResponseStream,
    http::{HeaderMap, HeaderValue, Method},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, rc::Rc, sync::Arc, time::Duration};
use tokio::sync::Mutex;
use url::Url;

pub(super) fn request(input: inference::llm::Message) -> crate::Request {
    crate::Request {
        message: Arc::new(input),
        metadata: json!({}),
        tools: None,
        limits: Default::default(),
        priority: 0,
        detached: false,
        require_approval: false,
    }
}

pub struct Connection {
    pub card: Url,
    pub http_client: Option<String>,
}

struct Interface {
    url: Url,
    tenant: Option<String>,
    streaming: bool,
    input_modes: Vec<String>,
    identity: String,
}

pub struct Remote {
    client: Arc<NamedClient>,
    access: crate::access::Access,
    pub(super) client_id: Option<String>,
    pub(super) card: Url,
    interface: Mutex<Option<Rc<Interface>>>,
}

#[derive(Clone)]
pub struct ArtifactLinks {
    pub id: uuid::Uuid,
    pub endpoint: url::Url,
    pub inline_bytes: usize,
}

pub struct Publication<Clients> {
    pub links: Option<ArtifactLinks>,
    pub accept_client_contexts: bool,
    pub agent: String,
    pub clients: Clients,
    pub artifact_input_modes: Vec<String>,
    pub artifact_output_modes: Vec<String>,
}

impl<Clients> Publication<Clients> {
    pub fn serves_artifacts(&self) -> bool {
        self.links.is_some()
    }
}

pub use http::service_url;
pub struct ReplyStream {
    rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
    caller: crate::access::Access,
    agent: String,
}

impl ReplyStream {
    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        let frame = self.rx.recv().await?;
        // A frame may have been queued before the producer observed revocation.
        self.caller
            .permitted("agent", &self.agent, "view")
            .then_some(frame)
    }
}

pub(super) fn load(
    config: &super::Builder<'_>,
    clients: &BTreeMap<String, Arc<NamedClient>>,
) -> crate::Result<BTreeMap<String, Remote>> {
    let mut system = None;
    let mut remotes = BTreeMap::new();
    for (id, agent) in config.agents {
        let Some(connection) = &agent.a2a else {
            continue;
        };
        let client = match &connection.http_client {
            Some(name) => clients
                .get(name)
                .ok_or_else(|| {
                    crate::Error::RemoteClient(format!("unknown A2A http-client for agent '{id}'"))
                })?
                .clone(),
            None => {
                if system.is_none() {
                    system = Some(Arc::new(http::ClientOptions::default().build()?));
                }
                system.as_ref().unwrap().clone()
            }
        };
        remotes.insert(
            id.clone(),
            Remote {
                client,
                access: config.access.agent(id),
                client_id: connection.http_client.clone(),
                card: connection.card.clone(),
                interface: Mutex::new(None),
            },
        );
    }
    Ok(remotes)
}

fn error(code: &'static str) -> AgentError {
    AgentError::new(crate::registry::errors::Kind::Agent, code, "agent", code)
}

// Canonical UUIDs are reserved for server-issued IDs, including expired and foreign contexts.
pub(super) fn client_context(id: &str) -> bool {
    super::artifacts::valid_label(id) && uuid::Uuid::parse_str(id).is_err()
}

fn invalid() -> AgentError {
    error("A2A_INVALID_RESPONSE")
}

fn id(value: &Value) -> Result<&str, AgentError> {
    value
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(invalid)
}

fn text(message: &Value, mut files: Option<&mut Vec<Input>>) -> Result<String, AgentError> {
    let mut has_data = false;
    let mut content = String::new();
    for part in message["parts"].as_array().ok_or_else(invalid)? {
        if part.get("data").is_some() {
            let inputs = files
                .as_mut()
                .ok_or_else(|| error("A2A_UNSUPPORTED_PART"))?;
            inputs.push(files::data_input(part, None, "data.json")?);
            has_data = true;
            continue;
        }
        if part.get("raw").is_some() || part.get("url").is_some() {
            return Err(error("A2A_UNSUPPORTED_PART"));
        }
        content.push_str(part["text"].as_str().ok_or_else(invalid)?);
    }
    if !has_data && content.trim().is_empty() {
        return Err(invalid());
    }
    Ok(content)
}

fn reply(message: &Value, files: Option<&mut Vec<Input>>) -> Result<String, AgentError> {
    if message["role"] != "ROLE_AGENT" {
        return Err(invalid());
    }
    id(&message["messageId"])?;
    text(message, files)
}

fn response_result(
    mut response: Value,
    method: &str,
    request_id: &str,
) -> Result<Value, AgentError> {
    if response["jsonrpc"] != "2.0" || response["id"] != request_id {
        return Err(invalid());
    }
    if let Some(fault) = response.get("error") {
        return Err(error(match (method, fault["code"].as_i64()) {
            ("CancelTask", Some(-32002)) => "A2A_NOT_CANCELABLE",
            ("CancelTask", Some(-32601 | -32004)) => "A2A_CANCEL_UNSUPPORTED",
            _ => "A2A_RPC_ERROR",
        }));
    }
    if !response["result"].is_object() {
        return Err(invalid());
    }
    Ok(response["result"].take())
}

async fn read_json(body: ResponseStream) -> Result<Value, AgentError> {
    let bytes = body
        .collect()
        .await
        .map_err(|_| error("A2A_TRANSPORT_ERROR"))?;
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

impl Remote {
    async fn request(
        &self,
        url: &Url,
        rpc: Option<Value>,
        accept: &'static str,
    ) -> Result<http::http::Response<ResponseStream>, AgentError> {
        if let Some(id) = &self.client_id
            && !self.access.enforce("http-client", id, "request")
        {
            return Err(crate::registry::errors::denied());
        }
        let mut headers = HeaderMap::new();
        headers.insert("a2a-version", HeaderValue::from_static("1.0"));
        headers.insert("accept", HeaderValue::from_static(accept));
        let method = if rpc.is_some() {
            Method::POST
        } else {
            Method::GET
        };
        let body = rpc.map(|r| (r.to_string().into(), "application/json"));
        let response = self
            .client
            .request_stream(method, url.as_str(), &[], headers, body)
            .await
            .map_err(|_| error("A2A_TRANSPORT_ERROR"))?;
        if !response.status().is_success() {
            let mut err = error("A2A_HTTP_ERROR");
            err.retryable = response.status().is_server_error()
                || matches!(response.status().as_u16(), 408 | 429);
            return Err(err);
        }
        Ok(response)
    }

    async fn discover(&self) -> Result<Rc<Interface>, AgentError> {
        let mut cache = self.interface.lock().await;
        if let Some(endpoint) = cache.as_ref() {
            return Ok(endpoint.clone());
        }
        let card = read_json(
            self.request(&self.card, None, "application/json")
                .await?
                .into_body(),
        )
        .await?;
        let endpoint = card["supportedInterfaces"]
            .as_array()
            .ok_or_else(invalid)?
            .iter()
            .find_map(|i| {
                if i["protocolBinding"] != "JSONRPC" || i["protocolVersion"] != "1.0" {
                    return None;
                }
                let url = service_url(i["url"].as_str()?)?;
                // Never send task data or configured credentials to a card-selected third party.
                if url.origin() != self.card.origin() {
                    return None;
                }
                let tenant = match i.get("tenant") {
                    Some(t) => Some(t.as_str()?.to_owned()),
                    None => None,
                };
                let identity = json!([self.card.as_str(), self.client_id, url.as_str(), tenant]);
                Some(Rc::new(Interface {
                    identity: format!("{:x}", Sha256::digest(identity.to_string())),
                    url,
                    tenant,
                    streaming: card["capabilities"]["streaming"] == true,
                    input_modes: card["defaultInputModes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect(),
                }))
            })
            .ok_or_else(|| error("A2A_NO_INTERFACE"))?;
        *cache = Some(endpoint.clone());
        Ok(endpoint)
    }

    async fn interface_for(&self, task: &RegisteredTask) -> Result<Rc<Interface>, AgentError> {
        let endpoint = self.discover().await?;
        if task
            .remote_endpoint
            .get_or_init(|| endpoint.identity.clone())
            != &endpoint.identity
        {
            return Err(error("RECOVERY_FAILED"));
        }
        Ok(endpoint)
    }

    async fn call(
        &self,
        endpoint: &Interface,
        method: &str,
        request_id: &str,
        params: Value,
    ) -> Result<Value, AgentError> {
        let response = self
            .rpc(endpoint, method, request_id, params, false)
            .await?;
        response_result(read_json(response.into_body()).await?, method, request_id)
    }

    async fn rpc(
        &self,
        endpoint: &Interface,
        method: &str,
        request_id: &str,
        mut params: Value,
        streaming: bool,
    ) -> Result<http::http::Response<ResponseStream>, AgentError> {
        if let Some(tenant) = &endpoint.tenant {
            params["tenant"] = json!(tenant)
        }
        let mut rpc = json!({"jsonrpc":"2.0","id":request_id,"method":method});
        rpc["params"] = params;
        let accept = if streaming {
            "text/event-stream, application/json"
        } else {
            "application/json"
        };
        self.request(&endpoint.url, Some(rpc), accept).await
    }

    async fn get(&self, endpoint: &Interface, tid: &str) -> Result<Value, AgentError> {
        for attempt in 0..=2 {
            let result = self
                .call(
                    endpoint,
                    "GetTask",
                    &uuid::Uuid::new_v4().to_string(),
                    json!({"id":tid,"historyLength":0}),
                )
                .await;
            match result {
                Err(e) if attempt < 2 && transient(&e) => {
                    tokio::time::sleep(Duration::from_millis(100 << attempt)).await
                }
                done => return done,
            }
        }
        unreachable!()
    }

    async fn decision(registry: &Registry, task: &Rc<RegisteredTask>, decision: &'static str) {
        if task.outcome().is_some() || task.finishing.get() {
            return;
        }
        let decision = match registry.save_cancel(task, decision).await {
            Ok(()) => decision,
            Err(e) => {
                tracing::warn!(task_id=task.task.id,code=%e.code,"Cannot persist A2A cancel outcome");
                "unknown"
            }
        };
        if task.outcome().is_none() && !task.finishing.get() {
            task.cancel_decision(decision);
        }
    }

    pub(super) async fn cancel(&self, registry: &Registry, task: Rc<RegisteredTask>) {
        if !task.remote_live.get() {
            return;
        }
        let Ok(endpoint) = self.interface_for(&task).await else {
            Self::decision(registry, &task, "unknown").await;
            return;
        };
        // The first Task response may still be committing the ID needed by CancelTask.
        let mut changed = task.changes();
        while task.changing.get() && task.remote_live.get() {
            changed.changed().await.expect("task holds sender");
        }
        if !task.remote_live.get() || task.cancel_status.get() != Some("pending") {
            return;
        }
        if registry.save_remote(&task, None).await.is_err() {
            task.cancel_decision("unknown");
            return;
        }
        if !task.remote_live.get() || task.finishing.get() {
            return;
        }
        let tid = task
            .remote_id
            .get()
            .expect("cancel queued after assignment");
        let result = self
            .call(
                &endpoint,
                "CancelTask",
                &uuid::Uuid::new_v4().to_string(),
                json!({"id":tid}),
            )
            .await;
        if task.outcome().is_some() {
            return;
        }
        let (snapshot, decision) = match result {
            Ok(t) => (Ok(t), "unknown"),
            Err(e) if e.code == "A2A_CANCEL_UNSUPPORTED" => {
                Self::decision(registry, &task, "unsupported").await;
                return;
            }
            Err(e) => {
                let status = if e.code == "A2A_NOT_CANCELABLE" {
                    "rejected"
                } else {
                    "unknown"
                };
                (self.get(&endpoint, tid).await, status)
            }
        };
        if task.outcome().is_some() {
            return;
        }
        let Ok(remote) = snapshot else {
            Self::decision(registry, &task, decision).await;
            return;
        };
        let Ok(state) = bind(&task, &remote) else {
            Self::decision(registry, &task, "unknown").await;
            return;
        };
        match state {
            "TASK_STATE_CANCELED"
            | "TASK_STATE_REJECTED"
            | "TASK_STATE_FAILED"
            | "TASK_STATE_COMPLETED" => {
                let outcome = terminal(self, &endpoint, registry, &task, &remote, state).await;
                if task.database_registration.get() {
                    let reply = match outcome {
                        Ok(Some(v)) => Ok(v),
                        Err(e) => Err(e),
                        Ok(None) => return,
                    };
                    if let Some(finish) =
                        task.prepare_finish(reply, Status::Failed, super::events::now())
                    {
                        registry
                            .persist_terminal(
                                registry.system_database.as_ref().expect("registered task"),
                                &task,
                                finish,
                            )
                            .await;
                    }
                    return;
                }
                let store = registry.store.borrow();
                match outcome {
                    Ok(Some(reply)) => {
                        task.complete(reply);
                        if task.task.parent_id.is_some() {
                            let _ = store.forward_input(&store.lineage(&task)[0], false);
                        }
                        store.wake.notify_one();
                    }
                    Err(e) => {
                        if task.fail(Status::Failed, e) {
                            store.cancel_children(task.clone())
                        }
                    }
                    Ok(None) => {}
                }
            }
            _ => Self::decision(registry, &task, decision).await,
        }
    }

    async fn dispatch(
        &self,
        registry: &Registry,
        step: &Step,
        endpoint: &Interface,
        stream: &mut Option<stream::Stream>,
    ) -> Result<Value, AgentError> {
        let task = step.active()?;
        let target = task.executor_id();
        let mut parts = match task.prompt.borrow().latest() {
            inference::llm::Message::Text { content, .. } => vec![json!({"text":content})],
            inference::llm::Message::UserParts(parts) => parts
                .iter()
                .map(|p| match p {
                    inference::llm::Part::Text(s) => Ok(json!({"text":s})),
                    _ => Err(error("A2A_UNSUPPORTED_PART")),
                })
                .collect::<Result<Vec<_>, _>>()?,
            _ => return Err(error("A2A_UNSUPPORTED_PART")),
        };
        if task.remote_id.get().is_none() {
            files::attach(registry, step, endpoint, &mut parts).await?;
        }
        let mid = uuid::Uuid::new_v4().to_string();
        let mut message = json!({"messageId":mid,"role":"ROLE_USER"});
        message["parts"] = Value::Array(parts);
        if let Some(task_id) = task.remote_id.get() {
            message["taskId"] = json!(task_id);
        } else if task.database_registration.get() {
            if let Some(ctx) = registry.remote_context(task, &endpoint.identity).await? {
                bind_id(&task.remote_context_id, &ctx)?;
            }
        } else {
            // A new task may reuse the dialogue, never a prior task ID.
            let local = &task.task;
            let records = registry.store.borrow().find(
                &local.owner_id,
                &local.initiator,
                &Scope::Context(local.context_id.clone()),
            );
            if let Some(ctx) = records.iter().rev().find_map(|r| match r {
                Record::Task(t)
                    if t.executor_id() == target
                        && t.status() == Status::Completed
                        && t.remote_endpoint.get() == Some(&endpoint.identity) =>
                {
                    t.remote_context_id.get()
                }
                _ => None,
            }) {
                let _ = task.remote_context_id.set(ctx.clone());
            }
        }
        if let Some(ctx) = task.remote_context_id.get() {
            message["contextId"] = json!(ctx);
        }
        task.remote_observe.set(true);
        registry
            .save_remote(
                task,
                Some(("a2aSend", json!({"messageId":mid,"agentId":target}))),
            )
            .await?;
        step.active()?;
        registry.check_run(task, registry.live(target)?.as_ref())?;
        task.save_generation()?;
        task.remote_live.set(true);
        let mut params = json!({"configuration":{"historyLength":0}});
        params["message"] = message;
        if endpoint.streaming {
            self.open(endpoint, "SendStreamingMessage", &mid, params, stream)
                .await
        } else {
            params["configuration"]["returnImmediately"] = json!(true);
            self.call(endpoint, "SendMessage", &mid, params).await
        }
    }

    pub(super) async fn send(
        &self,
        registry: &Registry,
        step: &Step,
    ) -> Result<Option<Turn>, AgentError> {
        let task = step.active()?;
        let endpoint = self.interface_for(task).await?;
        task.wait_cancel().await;
        step.active()?;
        let mut stream = None;
        let mut reconnect = endpoint.streaming;
        let mut last = None;
        let mut remote = if task.remote_observe.get() {
            // Recover an accepted send by ID. Never submit the last user message again.
            let tid = task
                .remote_id
                .get()
                .ok_or_else(|| error("A2A_SEND_UNKNOWN"))?;
            last = task
                .snapshot()
                .iter()
                .rev()
                .take_while(|e| e.meta.kind != "a2aSend")
                .find(|e| e.meta.kind == "a2aStatus")
                .and_then(|e| e.data["state"].as_str())
                .map(str::to_owned);
            self.get(&endpoint, tid).await?
        } else {
            let sent = self.dispatch(registry, step, &endpoint, &mut stream).await;
            step.active()?;
            match sent {
                Ok(mut result) => match (result.get("message"), result.get("task")) {
                    (Some(message), None) if task.remote_id.get().is_none() => {
                        let mut files = Vec::new();
                        let content = reply(message, Some(&mut files))?;
                        if let Some(ctx) = message.get("contextId") {
                            bind_id(&task.remote_context_id, id(ctx)?)?;
                        }
                        task.remote_live.set(false);
                        task.remote_observe.set(false);
                        return finish(registry, task, content, files)
                            .await
                            .map(|v| v.map(Turn::Reply));
                    }
                    (None, Some(_)) => result["task"].take(),
                    _ => return Err(invalid()),
                },
                // A continuation may have reached the server. Never replay SendMessage.
                Err(e) if transient(&e) && task.remote_id.get().is_some() => {
                    self.get(&endpoint, task.remote_id.get().unwrap()).await?
                }
                Err(e) => return Err(e),
            }
        };
        let mut delay = 100;
        loop {
            let first = task.remote_id.get().is_none();
            if !first {
                task.wait_cancel().await;
            }
            step.active()?;
            let state = bind(task, &remote)?;
            let tid = task.remote_id.get().unwrap();
            if first && state == "TASK_STATE_COMPLETED" && task.database_registration.get() {
                // Downloads may be interrupted. Keep the ID before reading any remote files.
                registry.save_remote(task, None).await?;
                step.active()?;
            }
            if first && task.cancel_status.get() == Some("pending") {
                registry.store.borrow().queue_cancel(task);
            }
            match state {
                "TASK_STATE_SUBMITTED" | "TASK_STATE_WORKING" => {
                    if last.as_deref() != Some(state) {
                        let data = json!({"state":state,"remoteId":tid,"remoteContextId":task.remote_context_id.get()});
                        registry
                            .save_remote(task, Some(("a2aStatus", data)))
                            .await?;
                        step.active()?;
                        task.save_generation()?;
                        last = Some(state.to_owned());
                    }
                    if let Some(subscription) = &mut stream {
                        match subscription.update(&mut remote).await {
                            Ok(()) => continue,
                            Err(e) if transient(&e) => {
                                stream = None;
                                remote = self.get(&endpoint, tid).await?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    if reconnect {
                        reconnect = false;
                        let request_id = uuid::Uuid::new_v4().to_string();
                        match self
                            .open(
                                &endpoint,
                                "SubscribeToTask",
                                &request_id,
                                json!({"id":tid}),
                                &mut stream,
                            )
                            .await
                        {
                            Ok(mut result) => {
                                remote = result["task"].take();
                                continue;
                            }
                            Err(e) if transient(&e) || e.code == "A2A_RPC_ERROR" => {}
                            Err(e) => return Err(e),
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    delay = (delay * 2).min(1000);
                    task.wait_cancel().await;
                    step.active()?;
                    remote = self.get(&endpoint, tid).await?;
                }
                "TASK_STATE_INPUT_REQUIRED" if !task.is_input_job.get() => {
                    let message = &remote["status"]["message"];
                    let question = reply(message, None)?;
                    let question_id = id(&message["messageId"])?;
                    if task.remote_question.borrow().as_deref() == Some(question_id) {
                        return Err(error("A2A_SEND_UNKNOWN"));
                    }
                    task.remote_question.replace(Some(question_id.to_owned()));
                    task.remote_observe.set(false);
                    return Ok(Some(Turn::Wait(Box::new(Command::RequireInput(
                        task.phase_id.get(),
                        json!({
                            "question":question,"callId":next_id()
                        }),
                    )))));
                }
                _ => {
                    return terminal(self, &endpoint, registry, task, &remote, state)
                        .await
                        .map(|v| v.map(Turn::Reply));
                }
            }
        }
    }
}

fn transient(e: &AgentError) -> bool {
    matches!(
        e.code.as_ref(),
        "A2A_TRANSPORT_ERROR" | "A2A_STREAM_INTERRUPTED"
    ) || e.retryable
}

fn bind_id(cell: &std::cell::OnceCell<String>, value: &str) -> Result<(), AgentError> {
    if cell.get_or_init(|| value.into()) != value {
        return Err(invalid());
    }
    Ok(())
}

fn bind<'a>(task: &RegisteredTask, remote: &'a Value) -> Result<&'a str, AgentError> {
    let state = id(&remote["status"]["state"])?;
    let tid = id(&remote["id"])?;
    let ctx = id(&remote["contextId"])?;
    bind_id(&task.remote_context_id, ctx)?;
    bind_id(&task.remote_id, tid)?;
    Ok(state)
}

async fn finish(
    registry: &Registry,
    task: &Rc<RegisteredTask>,
    content: String,
    files: Vec<Input>,
) -> Result<Option<Value>, AgentError> {
    let reply = json!({"finishReason":"stop","message":{"role":"assistant","content":content}});
    if !files.is_empty() {
        // A restart after publication must use this reply without importing another version.
        task.invalidate_continuation()?;
        registry
            .publish_with_reply(Record::Task(task.clone()), files, Some(&reply))
            .await?;
    }
    Ok(Some(reply))
}

async fn terminal(
    client: &Remote,
    endpoint: &Interface,
    registry: &Registry,
    task: &Rc<RegisteredTask>,
    remote: &Value,
    state: &str,
) -> Result<Option<Value>, AgentError> {
    // GetTask and CancelTask can report the same completion during a volume write.
    if !task.remote_live.replace(false) {
        return Ok(None);
    }
    task.remote_observe.set(false);
    match state {
        "TASK_STATE_COMPLETED" => {
            let mut files = Vec::new();
            let mut content = String::new();
            if let Some(items) = remote.get("artifacts") {
                let mut ids = std::collections::BTreeSet::new();
                let max = task.limits().max_artifact_bytes as usize;
                let mut downloads = files::Downloads {
                    client,
                    endpoint,
                    tid: id(&remote["id"])?,
                    left: max,
                };
                for item in items.as_array().ok_or_else(invalid)? {
                    let aid = id(&item["artifactId"])?;
                    if !ids.insert(aid) {
                        return Err(invalid());
                    }
                    files.push(
                        files::result(item, aid, &mut content, max, &mut downloads)
                            .await
                            .map_err(|e| {
                                if e.code == "STORAGE_LIMIT" {
                                    registry.store.borrow().fail_limit(task, "STORAGE_LIMIT")
                                } else {
                                    e
                                }
                            })?,
                    );
                }
            }
            if content.is_empty() && (files.is_empty() || remote["status"].get("message").is_some())
            {
                content = reply(&remote["status"]["message"], Some(&mut files))?;
            }
            finish(registry, task, content, files).await
        }
        "TASK_STATE_CANCELED" => {
            if task.cancel_status.get() == Some("unknown") {
                task.cancel_decision("confirmed");
            }
            registry.store.borrow().cancel(task.clone());
            Ok(None)
        }
        "TASK_STATE_REJECTED" => {
            registry
                .store
                .borrow()
                .reject(task.clone(), error("A2A_REJECTED"));
            Ok(None)
        }
        "TASK_STATE_FAILED" => Err(error("A2A_TASK_FAILED")),
        _ => Err(error("A2A_UNSUPPORTED_STATE")),
    }
}

#[cfg(test)]
mod access_tests {
    use super::ReplyStream;
    use access::{AccessManager, Grants};
    use anyhow::Result;

    #[tokio::test]
    async fn revoke_updates_existing_delegates_and_future_instances() -> Result<()> {
        let assignment = |id: &str| (id.into(), vec!["shared".into()], Grants::default());
        let manager = AccessManager::resolve(
            toml::from_str("mode='strict'")?,
            vec![toml::from_str(
                "id='shared'\n[[agent]]\nid='helper'\nactions=['view','run']",
            )?],
            vec![toml::from_str("id='alice'\nroles=['shared']")?],
            vec![assignment("workers")],
            vec![assignment("helper")],
            |_, _| true,
        )?;
        let user = manager.principal("alice").unwrap();
        let worker = manager.instance("workers", 1u64);
        let helper = manager.agent("helper");
        let delegated = user.delegate(&worker).delegate(&helper);
        assert!(delegated.visible("agent", "helper"));
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let mut stream = ReplyStream {
            rx,
            caller: delegated.clone(),
            agent: "helper".into(),
        };
        tx.try_send(vec![1])?;
        assert!(manager.revoke("group:workers", "agent:helper", "view")?);
        assert!(stream.recv().await.is_none());
        assert!(!delegated.permitted("agent", "helper", "view"));
        assert!(
            !manager
                .instance("workers", 2u64)
                .permitted("agent", "helper", "view")
        );
        assert!(delegated.permitted("agent", "helper", "run"));
        assert!(manager.revoke("agent:helper", "agent:helper", "run")?);
        assert!(!delegated.visible("agent", "helper"));
        assert!(user.permitted("agent", "helper", "run"));
        assert!(helper.permitted("agent", "helper", "view"));
        assert!(
            manager
                .revoke("group:missing", "agent:helper", "view")
                .is_err()
        );
        assert!(manager.revoke("group:workers", "agent:*", "view").is_err());
        assert!(
            manager
                .revoke("group:workers", "agent:helper", "read")
                .is_err()
        );
        Ok(())
    }
}
