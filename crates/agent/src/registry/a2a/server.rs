use super::{ArtifactLinks, ReplyStream};
use super::{Command, Record, RegisteredTask, Registry, Scope, Status, files};
use crate::{
    access::Access,
    registry::{events::Outcome, persistence::incoming},
};
use http::application::HttpRequest;
type ReplyBody = http::application::ReplyBody<ReplyStream>;
type Reply = Result<Response<ReplyBody>, StatusCode>;
use http::http::{Response, StatusCode, header};
use serde_json::{Value, json};
use std::{rc::Rc, sync::Arc};
use tokio::sync::mpsc;

type Fault = (i32, &'static str);
const INVALID: Fault = (-32602, "Invalid params");
const MISSING: Fault = (-32001, "Task not found");
const UNSUPPORTED: Fault = (-32004, "Unsupported operation");
const INTERNAL: Fault = (-32603, "Internal error");

fn key(value: &Value) -> Result<&str, Fault> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 512)
        .ok_or(INVALID)
}

fn supports_version(request: &HttpRequest) -> bool {
    let mut found = false;
    for value in request.headers.get_all("a2a-version") {
        if value != "1.0" {
            return false;
        }
        found = true;
    }
    let query = request.uri.query().unwrap_or_default();
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if name == "A2A-Version" {
            if value != "1.0" {
                return false;
            }
            found = true;
        }
    }
    found
}

fn context_id(task: &RegisteredTask) -> &str {
    task.client_context.get().unwrap_or(&task.task.context_id)
}

fn output_modes(configured: &[String], method: &str, params: &Value) -> Result<Vec<String>, Fault> {
    if !matches!(method, "SendMessage" | "SendStreamingMessage") {
        return Ok(configured.to_vec());
    }
    let Some(modes) = params["configuration"].get("acceptedOutputModes") else {
        return Ok(configured.to_vec());
    };
    let modes = modes.as_array().ok_or(INVALID)?;
    if modes.iter().any(|mode| !mode.is_string()) {
        return Err(INVALID);
    }
    let accepted = |mime: &str| {
        modes.is_empty()
            || modes
                .iter()
                .filter_map(Value::as_str)
                .any(|mode| files::matches_mode(mode, mime))
    };
    if !accepted("text/plain") {
        return Err((-32005, "Text response required"));
    }
    Ok(configured
        .iter()
        .filter(|mime| accepted(mime))
        .cloned()
        .collect())
}

impl Registry {
    pub async fn serve_a2a(
        &self,
        publication: &super::Publication<impl Sized>,
        caller: &Access,
        request: HttpRequest,
        stream: &mut Option<Subscription>,
        mut closed: tokio::sync::watch::Receiver<bool>,
    ) -> Reply {
        let owner = &publication.agent;
        if !caller.enforce("agent", owner, "view") {
            return Err(StatusCode::FORBIDDEN);
        }
        if request.method == http::http::Method::GET {
            let links = publication.links.as_ref().ok_or(StatusCode::NOT_FOUND)?;
            let (tid, aid, ticket) = files::parse_link(request.uri.query().unwrap_or_default())
                .ok_or(StatusCode::NOT_FOUND)?;
            let task = self
                .published_task(owner, caller, tid)
                .await
                .map_err(|_| StatusCode::NOT_FOUND)?;
            let file = files::download_file(
                &self.store.borrow(),
                &task,
                &publication.artifact_output_modes,
                links,
                aid,
                ticket,
            )
            .ok_or(StatusCode::NOT_FOUND)?;
            let bytes = file
                .clone()
                .read_async()
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            return Ok(Response::builder()
                .header(header::CONTENT_TYPE, &file.mime_type)
                .header(header::CONTENT_DISPOSITION, "attachment")
                .header("x-content-type-options", "nosniff")
                .header(header::CACHE_CONTROL, "no-store")
                .body(ReplyBody::Bytes(bytes))
                .unwrap());
        }
        let mut id = Value::Null;
        let result = match serde_json::from_slice::<Value>(&request.body) {
            Err(_) => Err((-32700, "Parse error")),
            Ok(rpc)
                if rpc["jsonrpc"] != "2.0"
                    || !rpc["method"].is_string()
                    || !(rpc["id"].is_string() || rpc["id"].is_number()) =>
            {
                Err((-32600, "Invalid request"))
            }
            Ok(mut rpc) => {
                id = rpc["id"].take();
                let method = rpc["method"].as_str().unwrap();
                let params = &rpc["params"];
                let action = match method {
                    "SendMessage" | "SendStreamingMessage"
                        if params["message"].get("taskId").is_some() =>
                    {
                        "send"
                    }
                    "SendMessage" | "SendStreamingMessage" => "run",
                    "CancelTask" => "manage",
                    _ => "view",
                };
                if action != "view" && !caller.enforce("agent", owner, action) {
                    return Err(StatusCode::FORBIDDEN);
                }
                if !supports_version(&request) {
                    Err((-32009, "Version not supported"))
                } else if !params.is_object() || params.get("tenant").is_some() {
                    Err(INVALID)
                } else {
                    let automatic = self.agents[owner].input_handler.is_some();
                    let response = async {
                        let outputs =
                            output_modes(&publication.artifact_output_modes, method, params)?;
                        let task = self
                            .rpc(
                                owner,
                                caller,
                                method,
                                params,
                                &publication.artifact_input_modes,
                                &outputs,
                                publication.accept_client_contexts,
                            )
                            .await?;
                        if method == "SendMessage" && params["configuration"]["returnImmediately"] != true {
                            tokio::select! {
                                _ = closed.wait_for(|v| *v) => return Err(INTERNAL),
                                () = task.wait_until((!automatic).then_some(Status::InputRequired)) => {}
                            }
                        }
                        Ok((task, outputs))
                    }
                    .await;
                    match response {
                        Ok((task, outputs))
                            if matches!(method, "SendStreamingMessage" | "SubscribeToTask") =>
                        {
                            let (tx, rx) = mpsc::channel(2);
                            let body = ReplyStream {
                                rx,
                                caller: caller.clone(),
                                agent: task.task.owner_id.clone(),
                            };
                            *stream = Some(Subscription {
                                caller: caller.clone(),
                                task,
                                automatic,
                                links: publication.links.clone(),
                                outputs,
                                registry: self.clone(),
                                id,
                                tx,
                            });
                            return Ok(Response::builder()
                                .header(header::CONTENT_TYPE, "text/event-stream")
                                .header(header::CACHE_CONTROL, "no-store")
                                .body(ReplyBody::Stream(body))
                                .unwrap());
                        }
                        Ok((task, outputs)) => render(
                            self,
                            caller,
                            &task,
                            automatic,
                            &outputs,
                            publication.links.as_ref(),
                        )
                        .await
                        .map(|result| {
                            if method == "SendMessage" {
                                json!({"task":result})
                            } else {
                                result
                            }
                        }),
                        Err(fault) => Err(fault),
                    }
                }
            }
        };
        let body = match result {
            Ok(data) => json!({"jsonrpc":"2.0","id":id,"result":data}),
            Err((code, message)) => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
            }
        };
        Ok(Response::builder()
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CACHE_CONTROL, "no-store")
            .body(ReplyBody::Bytes(body.to_string().into_bytes()))
            .unwrap())
    }

    async fn published_task(
        &self,
        owner: &str,
        caller: &Access,
        id: &str,
    ) -> Result<Rc<RegisteredTask>, Fault> {
        let local = self
            .store
            .borrow()
            .get(owner, caller.initiator(), &Scope::Tasks, id);
        if let Some(Record::Task(t)) = local
            && !(t.database_registration.get() && t.status() == Status::Completed)
        {
            return t.task.parent_id.is_none().then_some(t).ok_or(MISSING);
        }
        self.archived_publication(owner, caller, id)
            .await
            .map_err(|_| INTERNAL)?
            .ok_or(MISSING)
    }

    async fn rpc(
        &self,
        owner: &str,
        caller: &Access,
        method: &str,
        params: &Value,
        modes: &[String],
        outputs: &[String],
        accept_client_contexts: bool,
    ) -> Result<Rc<RegisteredTask>, Fault> {
        let agent = &self.agents[owner];
        let who = caller.initiator();
        let database = self.context_database(owner, who);
        match method {
            "GetTask" | "CancelTask" | "SubscribeToTask" => {
                let task = self
                    .published_task(owner, caller, key(&params["id"])?)
                    .await?;
                if method == "SubscribeToTask" && task.outcome().is_some() {
                    return Err(UNSUPPORTED);
                }
                if method == "CancelTask" {
                    if task.outcome().is_some() {
                        return Err((-32002, "Task not cancelable"));
                    }
                    self.store.borrow().cancel(task.clone());
                    if task.database_registration.get() {
                        task.wait_terminal().await;
                    }
                }
                return Ok(task);
            }
            "SendMessage" | "SendStreamingMessage" => {}
            _ => return Err((-32601, "Method not found")),
        }
        let options = &params["configuration"];
        if params.get("configuration").is_some() && !options.is_object() {
            return Err(INVALID);
        }
        if options.get("taskPushNotificationConfig").is_some() {
            return Err((-32003, "Push notifications not supported"));
        }
        if options
            .get("returnImmediately")
            .is_some_and(|v| !v.is_boolean())
        {
            return Err(INVALID);
        }
        let message = &params["message"];
        if message["role"] != "ROLE_USER" {
            return Err(INVALID);
        }
        let mid = key(&message["messageId"])?;
        let ctx = message.get("contextId").map(key).transpose()?;
        let tid = message.get("taskId").map(key).transpose()?;
        let (content, uploads) = files::incoming(
            message,
            if tid.is_some() { &[] } else { modes },
            agent.limits.max_artifact_bytes as usize,
        )
        .map_err(|_| (-32005, "Unsupported message parts"))?;
        let digest = crate::registry::artifacts::Upload::digest(&uploads);
        let index = (owner.to_owned(), who.to_owned(), mid.to_owned());
        // Serialize first use of a message or client alias, never the model turn.
        let guard = if database.is_some() {
            let lock = self
                .store
                .borrow_mut()
                .incoming_writes
                .entry((owner.into(), who.into()))
                .or_default()
                .clone();
            Some(lock.lock_owned().await)
        } else {
            None
        };
        let prior = if let Some((db, subject)) = &database {
            incoming::prior(db, owner, subject, mid, &content, digest)
                .await
                .map_err(|_| INTERNAL)?
        } else {
            let store = self.store.borrow();
            if let Some((id, position)) = store.incoming.get(&index) {
                let Some(Record::Task(task)) = store.get(owner, who, &Scope::Tasks, id) else {
                    return Err(MISSING);
                };
                let previous = task.at(*position).ok_or(INTERNAL)?;
                Some(incoming::Prior {
                    tid: Some(id.clone()),
                    initial: Some(*position == 1),
                    matches: Some(
                        previous.data["message"]["content"] == content
                            && (*position != 1 || task.upload_digest.get() == digest.as_ref()),
                    ),
                })
            } else {
                None
            }
        };
        let task = if let Some(previous) = prior {
            let id = previous.tid.ok_or(MISSING)?;
            let task = self.published_task(owner, caller, &id).await?;
            if previous.matches != Some(true)
                || tid != (!previous.initial.ok_or(INTERNAL)?).then_some(id.as_str())
                || ctx.is_some_and(|v| v != context_id(&task))
            {
                return Err(INVALID);
            }
            task
        } else {
            let input = inference::llm::Message::Text {
                role: "user".into(),
                content,
            };
            // Keep the original message position so a retry cannot answer a later question.
            if let Some(id) = tid {
                let task = self.published_task(owner, caller, id).await?;
                if ctx.is_some_and(|v| v != context_id(&task)) {
                    return Err(INVALID);
                }
                if database.is_some() {
                    if !task.database_registration.get() || task.outcome().is_some() {
                        return Err(UNSUPPORTED);
                    }
                    self.answer_input(&task, input, None, Some(mid))
                        .await
                        .map_err(|e| {
                            if e.code.starts_with("DATABASE_") {
                                INTERNAL
                            } else {
                                UNSUPPORTED
                            }
                        })?;
                } else {
                    let position = task.len();
                    let mut store = self.store.borrow_mut();
                    store
                        .incoming
                        .insert(index.clone(), (task.task.id.clone(), position));
                    if store.send_input(&task, input, None).is_err() {
                        store.incoming.remove(&index);
                        return Err(UNSUPPORTED);
                    }
                }
                task
            } else {
                let alias = ctx
                    .filter(|c| accept_client_contexts && super::client_context(c))
                    .map(|c| (owner.to_owned(), who.to_owned(), c.to_owned()));
                let scope = match (&alias, &database) {
                    (Some((_, _, name)), Some((db, subject))) => {
                        incoming::context(db, owner, subject, name)
                            .await
                            .map_err(|_| INTERNAL)?
                            .map_or(Scope::Tasks, Scope::Context)
                    }
                    (Some(key), None) => self
                        .store
                        .borrow()
                        .client_contexts
                        .get(key)
                        .map_or(Scope::Tasks, |id| Scope::Context(id.clone())),
                    (None, _) => ctx.map_or(Scope::Tasks, |c| Scope::Context(c.into())),
                };
                if let Scope::Context(id) = &scope
                    && database.is_some()
                    && self
                        .read_contexts(owner, who, Some(id))
                        .await
                        .map_err(|_| INTERNAL)?
                        .is_empty()
                {
                    return Err(MISSING);
                }
                let request = super::request(input);
                let tools = agent
                    .tools
                    .definitions(caller, &self.tools)
                    .into_iter()
                    .map(|(id, _)| id.to_owned())
                    .collect();
                let task = self
                    .store
                    .borrow()
                    .prepare_task(
                        owner,
                        who,
                        &scope,
                        agent.concurrency,
                        agent.limits,
                        Arc::new(request),
                        tools,
                        vec![],
                        database.is_some(),
                    )
                    .map_err(|_| MISSING)?;
                if let Some((_, _, name)) = &alias {
                    let _ = task.client_context.set(name.clone());
                }
                if !outputs.is_empty() {
                    let _ = task.output_modes.set(outputs.to_vec());
                }
                if let Some(digest) = digest {
                    if self
                        .store
                        .borrow()
                        .attach_uploads(&task, agent, uploads)
                        .is_err()
                    {
                        return Err((-32005, "Input exceeds storage limit"));
                    }
                    let _ = task.upload_digest.set(digest);
                }
                if let Some((db, subject)) = &database {
                    self.persist_registration(
                        db,
                        subject.clone(),
                        &task,
                        &scope,
                        caller.is_direct(),
                        None,
                        Some(mid),
                    )
                    .await
                    .map_err(|_| INTERNAL)?;
                }
                let mut store = self.store.borrow_mut();
                store.insert_registration(&scope, task.clone());
                task.bind_transitions(agent, caller, &store.notifications);
                let _ = task.caller.set(caller.clone());
                if database.is_none() || store.journals.contains_key(owner) {
                    store
                        .incoming
                        .insert(index.clone(), (task.task.id.clone(), 1));
                }
                if database.is_none() {
                    let admission = store.transition(&task, Command::Submit).and_then(|_| {
                        if task.status() == Status::Rejected {
                            store.save_transition(&task, Status::Rejected)?;
                        }
                        Ok(())
                    });
                    if admission.is_err() {
                        store.incoming.remove(&index);
                        store.rollback_registration(&task, &scope);
                        return Err(INTERNAL);
                    }
                }
                if database.is_none()
                    && let Some(key) = alias
                {
                    store
                        .client_contexts
                        .insert(key, task.task.context_id.clone());
                }
                task
            }
        };
        if database.is_some()
            && tid.is_none()
            && task.status() == Status::Created
            && !task.submitting()
        {
            self.submit_for_worker(&task, None, caller)
                .await
                .map_err(|_| INTERNAL)?;
        }
        drop(guard);
        Ok(task)
    }
}

fn snapshot(task: &RegisteredTask, automatic: bool) -> Value {
    let state = match task.status() {
        Status::Created | Status::Submitted => "TASK_STATE_SUBMITTED",
        Status::Working | Status::Paused | Status::ApprovalRequired => "TASK_STATE_WORKING",
        Status::InputRequired if automatic => "TASK_STATE_WORKING",
        Status::InputRequired => "TASK_STATE_INPUT_REQUIRED",
        Status::AuthRequired => "TASK_STATE_AUTH_REQUIRED",
        Status::Canceled => "TASK_STATE_CANCELED",
        Status::Failed | Status::Expired => "TASK_STATE_FAILED",
        Status::Rejected => "TASK_STATE_REJECTED",
        Status::Completed => "TASK_STATE_COMPLETED",
    };
    let mut result =
        json!({"id":task.task.id,"contextId":context_id(task),"status":{"state":state}});
    if let Some(Outcome::Completed(event)) = task.outcome() {
        result["artifacts"] = json!([{"artifactId":event.meta.id,"name":"answer.txt","parts":[{"text":event.data["message"]["content"]}]}]);
    }
    result
}

async fn render(
    registry: &Registry,
    caller: &Access,
    task: &Rc<RegisteredTask>,
    automatic: bool,
    modes: &[String],
    links: Option<&ArtifactLinks>,
) -> Result<Value, Fault> {
    // SendMessage and a live subscription can finish after their initial lookup.
    let stored;
    let task = if task.database_registration.get() && task.status() == Status::Completed {
        stored = registry
            .published_task(&task.task.owner_id, caller, &task.task.id)
            .await?;
        &stored
    } else {
        task
    };
    let mut result = snapshot(task, automatic);
    if !automatic && task.status() == Status::InputRequired {
        let event = task.at(task.phase_id.get()).ok_or(INTERNAL)?;
        let question = registry
            .visible_event(caller, task, &event.meta.id)
            .await
            .map_err(|_| INTERNAL)?
            .filter(|e| e.meta.kind == "inputRequired")
            .ok_or(MISSING)?;
        result["status"]["message"] = json!({"messageId":question.meta.id,"role":"ROLE_AGENT",
            "contextId":context_id(task),"taskId":task.task.id,"parts":[{"text":question.data["question"]}]});
    }
    if let Some(items) = result.get_mut("artifacts").and_then(Value::as_array_mut) {
        items.extend(
            files::outputs(&registry.store, task, modes, links)
                .await
                .map_err(|_| INTERNAL)?,
        );
    }
    Ok(result)
}

pub struct Subscription {
    caller: Access,
    task: Rc<RegisteredTask>,
    registry: Registry,
    outputs: Vec<String>,
    links: Option<ArtifactLinks>,
    automatic: bool,
    id: Value,
    tx: mpsc::Sender<Vec<u8>>,
}

impl Subscription {
    async fn emit(&self, result: Value) -> bool {
        let rpc = json!({"jsonrpc":"2.0","id":self.id,"result":result});
        self.tx
            .send(format!("data: {rpc}\n\n").into_bytes())
            .await
            .is_ok()
    }

    pub async fn run(self) {
        tokio::select! {
            biased;
            _ = self.caller.view_revoked(&self.task.task.owner_id) => {}
            _ = self.send_updates() => {}
        }
    }

    async fn send_updates(&self) {
        let mut changed = self.task.changes();
        let mut last = None;
        loop {
            let current = match render(
                &self.registry,
                &self.caller,
                &self.task,
                self.automatic,
                &self.outputs,
                self.links.as_ref(),
            )
            .await
            {
                Ok(snapshot) => snapshot,
                Err((code, message)) => {
                    let rpc = json!({"jsonrpc":"2.0","id":self.id,"error":{"code":code,"message":message}});
                    let _ = self.tx.send(format!("data: {rpc}\n\n").into_bytes()).await;
                    return;
                }
            };
            let state = &current["status"]["state"];
            let running = state == "TASK_STATE_SUBMITTED" || state == "TASK_STATE_WORKING";
            if last.as_ref() != Some(state) {
                let first = last.is_none();
                last = Some(state.clone());
                let result = if first {
                    json!({"task":current})
                } else {
                    for artifact in current["artifacts"].as_array().into_iter().flatten() {
                        if !self
                            .emit(json!({"artifactUpdate":{
                                "taskId":current["id"], "contextId":current["contextId"],
                                "artifact":artifact, "append":false, "lastChunk":true
                            }}))
                            .await
                        {
                            return;
                        }
                    }
                    json!({"statusUpdate":{"taskId":current["id"],"contextId":current["contextId"],
                        "status":current["status"]}})
                };
                if !self.emit(result).await || !running {
                    return;
                }
            }
            tokio::select! {
                _=self.tx.closed()=>return,
                _=changed.changed()=>{},
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::Settings;
    use std::collections::BTreeMap;
    type Volumes = Arc<BTreeMap<String, Arc<volume::Volume>>>;
    struct Project {
        agents: BTreeMap<String, Settings>,
        access: access::AccessManager,
        model: Arc<inference::llm::Model>,
    }

    impl Project {
        fn caller(&self, who: &str) -> Option<Access> {
            if who == "agent:a" {
                Some(self.access.agent("a"))
            } else {
                self.access.principal(who.strip_prefix("principal:")?)
            }
        }
    }

    fn build(config: &Project, volumes: &Volumes) -> crate::Result<Registry> {
        crate::registry::Builder {
            agents: &config.agents,
            access: &config.access,
            models: BTreeMap::from([("chat".into(), config.model.clone())]),
            databases: &Default::default(),
            memories: &Default::default(),
            tools: Default::default(),
            max_temporary_agents: 64,
        }
        .build(volumes, &Default::default())
    }

    fn test_project(dir: &std::path::Path) -> anyhow::Result<(Project, Volumes)> {
        let model = toml::from_str::<inference::llm::Declaration>(
            "model='Qwen'\nbase_url='https://example.invalid/v1/'",
        )?
        .resolve(&Default::default(), None)?;
        let settings = Settings {
            recovery_volume: Some("journal".into()),
            ..Settings::for_test("a", &model, Some(vec!["request_input".into()]))?
        };
        let access = access::AccessManager::resolve(
            Default::default(),
            vec![],
            vec![toml::from_str("id='other'")?],
            vec![],
            vec![("a".into(), Default::default(), Default::default())],
            |_, _| true,
        )?;
        let config = Project {
            agents: BTreeMap::from([("a".into(), settings)]),
            access,
            model: Arc::new(model),
        };
        let volume = Arc::new(volume::Volume::open(dir, false)?);
        Ok((
            config,
            Volumes::new([("journal".to_owned(), volume)].into()),
        ))
    }

    #[tokio::test]
    async fn selected_results_survive_restart_without_exposing_other_versions() -> anyhow::Result<()>
    {
        use crate::registry::artifacts::Input;
        let dir = tempfile::tempdir()?;
        let (mut config, volumes) = test_project(dir.path())?;
        let agent = config.agents.get_mut("a").unwrap();
        agent.persist_artifacts = true;
        agent.artifact_volume = Some("journal".into());
        agent
            .tools
            .as_mut()
            .unwrap()
            .push("artifact_publish".into());
        agent.limits.max_artifact_bytes = 4;
        let caller = config.access.agent("a");
        let modes = ["text/plain".to_owned()];
        let params = json!({"message":{"messageId":"m1","role":"ROLE_USER","parts":[{"text":"check"}]},
            "configuration":{"returnImmediately":true}});
        let registry = || build(&config, &volumes);
        let first = registry()?;
        let task = first
            .rpc("a", &caller, "SendMessage", &params, &[], &modes, false)
            .await
            .unwrap();
        let create = |name: &str, data: &str| Input::text(name.to_owned(), data.to_owned());
        let mut hidden = create("x.txt", "test");
        hidden.mime_type = "application/json".into();
        first
            .publish_artifacts(
                Record::Task(task.clone()),
                vec![
                    create("r.txt", "show"),
                    create("r.txt", "hide"),
                    create("answer.txt", "no"),
                    hidden,
                    create("../x", "no"),
                ],
            )
            .await?;
        drop((first, task));
        let first = registry()?;
        first.restore_records(&|who| config.caller(who))?;
        let task = first
            .rpc("a", &caller, "SendMessage", &params, &[], &modes, false)
            .await
            .unwrap();
        let candidate = first
            .store
            .borrow()
            .task_artifacts(&task)
            .next()
            .unwrap()
            .clone();
        assert_eq!(
            first
                .remove_artifacts(vec![candidate])
                .await
                .unwrap_err()
                .code,
            "ARTIFACT_IN_USE"
        );
        first
            .store
            .borrow()
            .transition(&task, Command::Start(Default::default()))?;
        let select = async |name: &str, version: usize| {
            let args = json!({"artifact":name,"version":version});
            first
                .artifact_tool("artifact_publish", &task, &args, "select", None)
                .await
        };
        for name in ["x.txt", "answer.txt", "../x"] {
            assert_eq!(
                select(name, 0).await.unwrap_err().code,
                "A2A_UNSUPPORTED_PART"
            );
        }
        select("r.txt", 0).await?;
        select("r.txt", 0).await?;
        assert_eq!(select("r.txt", 1).await.unwrap_err().code, "STORAGE_LIMIT");
        assert!(
            render(&first, &caller, &task, false, &modes, None)
                .await
                .unwrap()
                .get("artifacts")
                .is_none()
        );
        assert!(task.complete(
            json!({"finishReason":"stop","message":{"role":"assistant","content":"done"}})
        ));
        let reply = render(&first, &caller, &task, false, &modes, None)
            .await
            .unwrap();
        assert_eq!(reply["artifacts"].as_array().unwrap().len(), 2);
        assert_eq!(reply["artifacts"][1]["parts"][0]["raw"], "c2hvdw==");
        let links = ArtifactLinks {
            id: uuid::Uuid::new_v4(),
            endpoint: "https://agent.example/rpc".parse()?,
            inline_bytes: 3,
        };
        let ticket = async |r: &Registry, t: &Rc<RegisteredTask>| {
            let item = render(r, &caller, t, false, &modes, Some(&links))
                .await
                .unwrap();
            let url = item["artifacts"][1]["parts"][0]["url"].as_str().unwrap();
            let (tid, aid, ticket) = files::parse_link(url.split_once('?').unwrap().1).unwrap();
            assert_eq!(tid, t.task.id);
            assert_eq!(aid, item["artifacts"][1]["artifactId"]);
            ticket
        };
        let aid = reply["artifacts"][1]["artifactId"].as_str().unwrap();
        let get = |r: &Registry, t: &Rc<RegisteredTask>, token| {
            files::download_file(&r.store.borrow(), t, &modes, &links, aid, token)
        };
        let old = ticket(&first, &task).await;
        assert_eq!(get(&first, &task, old).unwrap().read()?, b"show");
        task.download_tickets
            .borrow_mut()
            .values_mut()
            .next()
            .unwrap()
            .0 -= std::time::Duration::from_secs(301);
        assert!(get(&first, &task, old).is_none());
        let renewed = ticket(&first, &task).await;
        assert_ne!(old, renewed);
        assert!(get(&first, &task, old).is_none());
        drop((first, task));

        let next = registry()?;
        next.restore_records(&|who| config.caller(who))?;
        let task = next
            .rpc("a", &caller, "SendMessage", &params, &[], &modes, false)
            .await
            .unwrap();
        assert_eq!(
            render(&next, &caller, &task, false, &modes, None)
                .await
                .unwrap(),
            reply
        );
        assert!(get(&next, &task, renewed).is_none());
        let live = ticket(&next, &task).await;
        assert!(get(&next, &task, live).is_some());
        assert!(
            files::download_file(&next.store.borrow(), &task, &[], &links, aid, live).is_none()
        );
        let restricted = render(&next, &caller, &task, false, &[], None)
            .await
            .unwrap();
        assert_eq!(restricted["artifacts"].as_array().unwrap().len(), 1);
        let selected = next
            .store
            .borrow()
            .task_artifacts(&task)
            .next()
            .unwrap()
            .clone();
        let volume = &volumes["journal"];
        let path = volume
            .list()?
            .into_iter()
            .find(|p| p.ends_with(&selected.file.id))
            .unwrap();
        volume.write(&path, b"oops")?;
        assert_eq!(
            render(&next, &caller, &task, false, &modes, None)
                .await
                .err(),
            Some(INTERNAL)
        );
        assert!(get(&next, &task, live).unwrap().read().is_err());
        next.remove_artifacts(vec![selected]).await?;
        assert!(get(&next, &task, live).is_none());
        assert_eq!(
            render(&next, &caller, &task, false, &modes, None)
                .await
                .unwrap(),
            restricted
        );
        Ok(())
    }

    #[tokio::test]
    async fn uploads_are_private_bounded_and_deduplicated_after_restart() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (mut config, volumes) = test_project(dir.path())?;
        let agent = config.agents.get_mut("a").unwrap();
        agent.limits.max_storage_bytes = 5;
        agent.limits.max_artifact_bytes = 4;
        let caller = config.access.agent("a");
        let modes = ["text/plain".to_owned()];
        let params = json!({"message":{"messageId":"m1","role":"ROLE_USER","parts":[{"text":"check"},
            {"filename":"a.txt","mediaType":"text/plain","raw":"QQ=="},
            {"filename":"a.txt","mediaType":"text/plain","raw":"QkM="}]},
            "configuration":{"returnImmediately":true}});
        let registry = || build(&config, &volumes);
        let first = registry()?;
        assert!(
            first
                .rpc("a", &caller, "SendMessage", &params, &[], &[], false)
                .await
                .is_err()
        );
        for bad in [
            json!({"filename":"../x","mediaType":"text/plain","raw":"QQ=="}),
            json!({"filename":"a","mediaType":"text/plain","raw":"%%"}),
            json!({"filename":"a","mediaType":"text/plain","raw":"QUJD"}),
            json!({"filename":"a","mediaType":"text/plain","raw":"QQ==","url":"https://example.invalid"}),
            json!({"filename":"a","mediaType":"image/png","raw":"QQ=="}),
        ] {
            let mut r = params.clone();
            r["message"]["parts"][1] = bad;
            assert_eq!(
                first
                    .rpc("a", &caller, "SendMessage", &r, &modes, &[], false)
                    .await
                    .err()
                    .unwrap()
                    .0,
                -32005
            );
        }
        assert!(first.store.borrow().records.is_empty());
        let task = first
            .rpc("a", &caller, "SendMessage", &params, &modes, &[], false)
            .await
            .unwrap();
        let id = task.task.id.clone();
        let file_id = task.input_artifacts.borrow()[1].version.file.id.clone();
        let mut another = params.clone();
        another["message"]["messageId"] = "m2".into();
        assert_eq!(
            first
                .rpc("a", &caller, "SendMessage", &another, &modes, &[], false)
                .await
                .err()
                .unwrap()
                .0,
            -32005
        );
        assert_eq!(first.store.borrow().records.len(), 2);
        assert_eq!(first.store.borrow().incoming.len(), 1);
        assert!(first.store.borrow().artifacts.is_empty());
        drop((first, task));

        let volume = &volumes["journal"];
        let path = &volume.list()?[0];
        let saved = volume.read(path)?;
        let mut corrupt: Value = serde_json::from_slice(&saved)?;
        corrupt["lineage"][0]["uploads"][0]["bytes"][0] = json!(0);
        volume.write(path, &serde_json::to_vec(&corrupt)?)?;
        let err = registry()?
            .restore_records(&|who| config.caller(who))
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("invalid A2A uploads"),
            "{err:#}"
        );
        volume.write(path, &saved)?;

        let restored = registry()?;
        restored.restore_records(&|who| config.caller(who))?;
        let task = restored
            .rpc(
                "a",
                &caller,
                "SendStreamingMessage",
                &params,
                &modes,
                &[],
                false,
            )
            .await
            .unwrap();
        assert_eq!(task.task.id, id);
        assert_eq!(task.input_artifacts.borrow()[1].version.file.id, file_id);
        let args = json!({"artifact":"a.txt","version":1,"input":true});
        assert_eq!(
            restored
                .artifact_tool("artifact_read", &task, &args, "read", None)
                .await?["text"],
            "BC"
        );
        let mut reply = another.clone();
        reply["message"]["taskId"] = id.clone().into();
        assert_eq!(
            restored
                .rpc("a", &caller, "SendMessage", &reply, &modes, &[], false)
                .await
                .err()
                .unwrap()
                .0,
            -32005
        );
        restored.store.borrow().cancel(task.clone());
        assert!(task.input_artifacts.borrow().is_empty());
        let saved: Value = serde_json::from_slice(&volume.read(path)?)?;
        assert!(saved["lineage"][0].get("uploads").is_none());
        let next = restored
            .rpc("a", &caller, "SendMessage", &another, &modes, &[], false)
            .await
            .unwrap();
        assert_ne!(next.task.id, id);
        drop((restored, task, next));

        let last = registry()?;
        last.restore_records(&|who| config.caller(who))?;
        let old = last
            .rpc("a", &caller, "SendMessage", &params, &modes, &[], false)
            .await
            .unwrap();
        assert_eq!(old.task.id, id);
        assert_eq!(old.status(), Status::Canceled);
        for key in ["name", "data", "order", "missing"] {
            let mut r = params.clone();
            let parts = r["message"]["parts"].as_array_mut().unwrap();
            match key {
                "name" => parts[1]["filename"] = "b.txt".into(),
                "data" => parts[1]["raw"] = "Wg==".into(),
                "order" => parts.swap(1, 2),
                _ => parts.truncate(1),
            }
            assert_eq!(
                last.rpc("a", &caller, "SendMessage", &r, &modes, &[], false)
                    .await
                    .err(),
                Some(INVALID)
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn recovery_blocks_admission_and_tool_dispatch_on_write_failure() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (config, volumes) = test_project(dir.path())?;
        let caller = config.access.agent("a");
        let registry = build(&config, &volumes)?;
        let params = json!({"message":{"messageId":"m1","role":"ROLE_USER","parts":[{"text":"check"}]},
            "configuration":{"returnImmediately":true}});
        let journal = dir.path().join("recovery");
        std::fs::write(&journal, "blocked")?;
        assert_eq!(
            registry
                .rpc("a", &caller, "SendMessage", &params, &[], &[], false)
                .await
                .err(),
            Some(INTERNAL)
        );
        {
            let store = registry.store.borrow();
            assert!(store.incoming.is_empty() && store.records.is_empty());
            assert!(store.next_ready("a").is_none());
        }
        std::fs::remove_file(&journal)?;
        let task = registry
            .rpc("a", &caller, "SendMessage", &params, &[], &[], false)
            .await
            .unwrap();
        let store = registry.store.borrow();
        store.transition(&task, Command::Start(Default::default()))?;
        std::fs::rename(&journal, dir.path().join("old"))?;
        std::fs::write(&journal, "blocked")?;
        let call = json!({"name":"stock","callId":"call-a","toolCallId":"provider"});
        store.record(&task, "toolCall", call.clone())?;
        assert_eq!(
            store.start_tool(&task, &call).unwrap_err().code,
            "RECOVERY_WRITE_FAILED"
        );
        assert_eq!(task.status(), Status::Failed);
        assert!(task.active_tool.borrow().is_none());
        Ok(())
    }

    #[tokio::test]
    async fn task_retention_rejects_replayed_a2a_messages_without_keeping_the_payload()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (mut config, volumes) = test_project(dir.path())?;
        config.agents.get_mut("a").unwrap().task_retention.ttl_ms = Some(5);
        let caller = config.access.agent("a");
        let params = json!({"message":{"messageId":"m1","role":"ROLE_USER","parts":[{"text":"private body"}]},
            "configuration":{"returnImmediately":true}});
        let first = build(&config, &volumes)?;
        let task = first
            .rpc("a", &caller, "SendMessage", &params, &[], &[], false)
            .await
            .unwrap();
        first.store.borrow().cancel(task.clone());
        let at = task.finished_at().unwrap();
        first.store.borrow_mut().clean_tasks(at + 4);
        assert!(first.store.borrow().records.contains_key(&task.task.id));

        // A failed rewrite must not drop the only record of this message.
        let journal = dir.path().join("recovery");
        let old = dir.path().join("old");
        std::fs::rename(&journal, &old)?;
        std::fs::write(&journal, "blocked")?;
        first.store.borrow_mut().clean_tasks(at + 5);
        assert!(first.store.borrow().records.contains_key(&task.task.id));
        std::fs::remove_file(&journal)?;
        std::fs::rename(old, journal)?;
        first.store.borrow_mut().clean_tasks(at + 5);
        let volume = &volumes["journal"];
        let marker = volume.read(&volume.list()?[0])?;
        assert!(!String::from_utf8(marker)?.contains("private body"));
        let next = build(&config, &volumes)?;
        next.restore_records(&|who| config.caller(who))?;
        for registry in [&first, &next] {
            assert_eq!(
                registry
                    .rpc("a", &caller, "SendMessage", &params, &[], &[], false)
                    .await
                    .err(),
                Some(MISSING)
            );
            assert!(!registry.store.borrow().records.contains_key(&task.task.id));
            assert!(registry.store.borrow().next_ready("a").is_none());
        }
        Ok(())
    }

    #[tokio::test]
    async fn recovery_deduplicates_a2a_rejection_before_admission() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (config, volumes) = test_project(dir.path())?;
        let caller = config.access.agent("a");
        let params = json!({"message":{"messageId":"m1","role":"ROLE_USER","parts":[{"text":"check"}]},
            "configuration":{"returnImmediately":true}});
        let first = build(&config, &volumes)?;
        first.store.borrow().drain_agent("a");
        let rejected = first
            .rpc("a", &caller, "SendMessage", &params, &[], &[], false)
            .await
            .unwrap();
        assert_eq!(rejected.status(), Status::Rejected);
        drop(first);
        let next = build(&config, &volumes)?;
        next.restore_records(&|who| config.caller(who))?;
        let retry = next
            .rpc("a", &caller, "SendMessage", &params, &[], &[], false)
            .await
            .unwrap();
        assert_eq!(retry.task.id, rejected.task.id);
        assert_eq!(retry.finished_at(), rejected.finished_at());
        assert_eq!(
            snapshot(&retry, false)["status"]["state"],
            "TASK_STATE_REJECTED"
        );
        assert!(matches!(retry.outcome(), Some(Outcome::Failed(_, e)) if e.code=="AGENT_DRAINING"));
        assert!(!next.store.borrow().busy("a"));
        Ok(())
    }

    #[tokio::test]
    async fn named_client_contexts_are_isolated_and_recovered() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (config, volumes) = test_project(dir.path())?;
        let caller = config.access.agent("a");
        let other = config.access.principal("other").unwrap();
        let registry = || build(&config, &volumes);
        let params = |mid: &str, ctx: &str| {
            json!({"message":{"messageId":mid, "contextId":ctx,
            "role":"ROLE_USER", "parts":[{"text":"check"}]}, "configuration":{"returnImmediately":true}})
        };
        let initial = params("1", "client-room");
        let first = registry()?;
        assert_eq!(
            first
                .rpc("a", &caller, "SendMessage", &initial, &[], &[], false)
                .await
                .err(),
            Some(MISSING)
        );
        let one = first
            .rpc("a", &caller, "SendMessage", &initial, &[], &[], true)
            .await
            .unwrap();
        assert_eq!(snapshot(&one, false)["contextId"], "client-room");
        let internal = one.task.context_id.clone();
        assert_ne!(internal, "client-room");
        let two = first
            .rpc("a", &other, "SendMessage", &initial, &[], &[], true)
            .await
            .unwrap();
        assert_ne!(two.task.context_id, internal);
        assert_eq!(
            first
                .rpc(
                    "a",
                    &other,
                    "SendMessage",
                    &params("2", &internal),
                    &[],
                    &[],
                    true
                )
                .await
                .err(),
            Some(MISSING)
        );
        drop(first);

        let next = registry()?;
        next.restore_records(&|who| config.caller(who))?;
        let retry = next
            .rpc("a", &caller, "SendMessage", &initial, &[], &[], true)
            .await
            .unwrap();
        assert_eq!(retry.task.id, one.task.id);
        assert_eq!(
            next.rpc(
                "a",
                &caller,
                "SendMessage",
                &params("1", "wrong"),
                &[],
                &[],
                true
            )
            .await
            .err(),
            Some(INVALID)
        );
        let follow = next
            .rpc(
                "a",
                &caller,
                "SendMessage",
                &params("2", "client-room"),
                &[],
                &[],
                true,
            )
            .await
            .unwrap();
        assert_eq!(follow.task.context_id, internal);
        assert_ne!(follow.task.id, one.task.id);
        Ok(())
    }

    #[tokio::test]
    async fn recovery_deduplicates_a2a_messages_before_generation() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (config, volumes) = test_project(dir.path())?;
        let caller = config.access.agent("a");
        let registry = || build(&config, &volumes);
        let mut params = json!({"message":{"messageId":"m1","role":"ROLE_USER","parts":[{"text":"check"}]},
            "configuration":{"returnImmediately":true}});
        let id = registry()?
            .rpc("a", &caller, "SendMessage", &params, &[], &[], false)
            .await
            .unwrap()
            .task
            .id
            .clone();
        {
            let first = registry()?;
            first.restore_records(&|who| config.caller(who))?;
            let task = first
                .rpc("a", &caller, "SendMessage", &params, &[], &[], false)
                .await
                .unwrap();
            assert_eq!(task.task.id, id);
            assert_eq!(task.status(), Status::Submitted);
            assert_eq!(task.len(), 3);
            let store = first.store.borrow();
            store.transition(&task, Command::Start(Default::default()))?;
            let step = crate::registry::limits::Step::begin(&store, &task)?;
            step.append_tool_message(inference::llm::Message::Calls {
                content: None,
                calls: vec![inference::llm::ToolCall {
                    id: "question".into(),
                    name: "request_input".into(),
                    arguments: Default::default(),
                }],
            })?;
            task.prompt.borrow_mut().pending = Some(Vec::new().into_iter());
            let data = json!({"callId":"call-a","toolCallId":"question","question":"Where?","name":"request_input"});
            store.record(&task, "toolCall", data.clone())?;
            store.transition(&task, Command::RequireInput(task.phase_id.get(), data))?;
            params["message"]["taskId"] = task.task.id.clone().into();
            params["message"]["messageId"] = "reply".into();
            params["message"]["parts"][0]["text"] = "north".into();
        }
        for _ in 0..2 {
            let next = registry()?;
            next.restore_records(&|who| config.caller(who))?;
            let task = next
                .rpc("a", &caller, "SendMessage", &params, &[], &[], false)
                .await
                .unwrap();
            assert_eq!(task.status(), Status::Submitted);
            assert_eq!(
                task.snapshot()
                    .iter()
                    .filter(|e| e.meta.kind == "toolResult")
                    .count(),
                1
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn recovery_deduplicates_a2a_message_when_child_tool_was_interrupted()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (config, volumes) = test_project(dir.path())?;
        let registry = || build(&config, &volumes);
        let caller = config.access.agent("a");
        let mut params = json!({"message":{"messageId":"m1","role":"ROLE_USER","parts":[{"text":"check"}]},
            "configuration":{"returnImmediately":true}});
        let (root_id, child_id) = {
            let first = registry()?;
            let root = first
                .rpc("a", &caller, "SendMessage", &params, &[], &[], false)
                .await
                .unwrap();
            let mut store = first.store.borrow_mut();
            store.transition(&root, Command::Start(Default::default()))?;
            let Ok(Record::Task(child)) = store.task(
                "a",
                caller.initiator(),
                &Scope::Children(root.task.id.clone()),
                Default::default(),
                Default::default(),
                root.task.request.clone(),
                vec![],
                vec![],
            ) else {
                panic!("expected child")
            };
            store.transition(&child, Command::Submit)?;
            store.transition(&child, Command::Start(Default::default()))?;
            let call = json!({"name":"stock","callId":"call-a","toolCallId":"provider"});
            store.record(&child, "toolCall", call.clone())?;
            store.start_tool(&child, &call)?;
            (root.task.id.clone(), child.task.id.clone())
        };
        let restored = registry()?;
        restored.restore_records(&|who| config.caller(who))?;
        let root = restored
            .rpc("a", &caller, "SendMessage", &params, &[], &[], false)
            .await
            .unwrap();
        assert_eq!(root.task.id, root_id);
        assert_eq!(root.status(), Status::Failed);
        let store = restored.store.borrow();
        let children = store.find("a", caller.initiator(), &Scope::Children(root_id));
        let [Record::Task(child)] = children.as_slice() else {
            panic!("expected one child")
        };
        assert_eq!(child.task.id, child_id);
        assert!(
            matches!(child.outcome(),Some(Outcome::Failed(_,e)) if e.code=="UNKNOWN_TOOL_RESULT")
        );
        assert!(!store.busy("a"));
        drop(store);
        params["message"]["parts"][0]["text"] = "different".into();
        assert_eq!(
            restored
                .rpc("a", &caller, "SendMessage", &params, &[], &[], false)
                .await
                .err(),
            Some(INVALID)
        );
        Ok(())
    }
}
