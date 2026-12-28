mod instances;
mod mcp;
pub(crate) mod memory;
pub(crate) mod worker;
use crate::{
    access::Access,
    agents::events::RegisteredTask,
    bindings::{self, Resources},
    error::SporeError,
    execution::ExecutionContext,
    executor::{
        Executor,
        hooks::{Hook, Observers, Point, Proposal, Queue, ToolHooks, now},
    },
    instance::InstanceId,
    module::{Capability, JsOptions, Module},
};
use anyhow::{Context, Result, ensure};
pub(crate) use instances::{Inbox, Instances};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{Semaphore, watch},
    time::Instant,
};

#[derive(Clone, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ContextField {
    CallId,
    AgentId,
    TaskId,
    ContextId,
    RemainingMs,
    ReadArtifact,
    Emit,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Annotations {
    pub read_only: bool,
    destructive: bool,
    pub open_world: bool,
    pub sensitive: bool,
    pub expensive: bool,
}

impl Default for Annotations {
    fn default() -> Self {
        Self {
            read_only: false,
            destructive: true,
            open_world: true,
            sensitive: false,
            expensive: false,
        }
    }
}

impl Annotations {
    pub fn destructive(self) -> bool {
        !self.read_only && self.destructive
    }

    pub fn for_tool(tools: &Registry, id: &str) -> Self {
        if builtin(id).is_some() {
            Self {
                read_only: !matches!(id, ARTIFACT_CREATE | ARTIFACT_PUBLISH | ARTIFACT_DELETE)
                    && !memory::WRITE.contains(&id),
                destructive: matches!(id, ARTIFACT_DELETE | memory::DELETE),
                sensitive: memory::ALL.contains(&id),
                open_world: matches!(id, REQUEST_INPUT | ARTIFACT_PUBLISH),
                ..Self::default()
            }
        } else {
            tools.get(id).map(|t| t.annotations).unwrap_or_default()
        }
    }
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Approval {
    #[default]
    Default,
    Always,
    Never,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Declaration {
    id: String,
    module: Option<String>,
    instance: Option<String>,
    handler: Option<String>,
    mcp: Option<mcp::Connection>,
    http_client: Option<String>,
    description: Option<String>,
    input_schema: Option<Value>,
    #[serde(default)]
    approval: Approval,
    #[serde(default)]
    annotations: Annotations,
    capabilities: Option<BTreeSet<Capability>>,
    #[serde(default)]
    context: BTreeSet<ContextField>,
    #[serde(default)]
    hooks: ToolHooks,
    timeout_ms: Option<u32>,
    max_concurrent: Option<usize>,
}

enum Target {
    Module(Arc<Module>, JsOptions),
    Instance(String),
    Mcp(Box<mcp::Remote>),
}

struct Contract {
    definition: Value,
    validator: jsonschema::Validator,
    output: Option<jsonschema::Validator>,
    mirrors: mcp::client::Mirrors,
    mcp_signature: Option<String>,
}

impl Contract {
    fn new(id: &str, schema: Value, description: Option<&str>) -> Result<Self> {
        let validator = llm::compile_schema(&schema)
            .map_err(|_| anyhow::anyhow!("invalid input_schema for tool '{id}'"))?;
        let mut definition = json!({"name":id,"inputSchema":schema});
        if let Some(description) = description {
            definition["description"] = description.into();
        }
        Ok(Self {
            definition,
            validator,
            output: None,
            mirrors: Default::default(),
            mcp_signature: None,
        })
    }
}

pub(crate) struct Tool {
    target: Target,
    handler: String,
    context: BTreeSet<ContextField>,
    contract: tokio::sync::OnceCell<Contract>,
    require_approval: bool,
    annotations: Annotations,
    pub tool_hooks: Arc<[Hook]>,
    timeout: Duration,
    slots: Semaphore,
}

impl Tool {
    pub(crate) fn hook_policy(&self) -> Value {
        let target = match &self.target {
            Target::Module(module, _) => json!(["module", module.name]),
            Target::Instance(id) => json!(["instance", id]),
            Target::Mcp(remote) => remote.binding(),
        };
        json!([
            target,
            self.handler,
            self.require_approval,
            self.tool_hooks
                .iter()
                .map(Hook::recovery_id)
                .collect::<Vec<_>>()
        ])
    }

    pub(crate) fn mcp_signature(&self) -> Option<&str> {
        self.contract.get()?.mcp_signature.as_deref()
    }

    pub fn local_definition(&self) -> Option<&Value> {
        if matches!(self.target, Target::Mcp(_)) {
            return None;
        }
        self.contract.get().map(|c| &c.definition)
    }

    pub fn publication_schema(&self) -> Result<&Value> {
        let local = self
            .local_definition()
            .context("cannot re-export an MCP tool")?;
        let schema = &local["inputSchema"];
        ensure!(
            mcp::client::Mirrors::parse(schema).is_ok_and(|fields| fields.is_empty()),
            "MCP server cannot mirror arguments into HTTP headers"
        );
        Ok(schema)
    }

    async fn load(&self, id: &str, resources: &Resources) -> Result<&Contract, &'static str> {
        if let Some(contract) = self.contract.get() {
            return Ok(contract);
        }
        let Target::Mcp(remote) = &self.target else {
            unreachable!()
        };
        self.contract
            .get_or_try_init(|| Box::pin(remote.discover(resources, id, &self.handler)))
            .await
    }

    pub async fn definition(&self, id: &str, resources: &Resources) -> Result<&Value, SporeError> {
        tokio::time::timeout(self.timeout, self.load(id, resources))
            .await
            .unwrap_or(Err("TOOL_TIMEOUT"))
            .map(|c| &c.definition)
            .map_err(|code| {
                SporeError::new("ToolError", code, "tool", format!("tool '{id}': {code}"))
            })
    }
}

pub(crate) type Registry = BTreeMap<String, Tool>;

pub(crate) async fn shutdown(tools: &Registry) {
    futures_util::future::join_all(tools.values().filter_map(|tool| match &tool.target {
        Target::Mcp(remote) => Some(remote.shutdown()),
        _ => None,
    }))
    .await;
}

pub(crate) const REQUEST_INPUT: &str = "request_input";
static INPUT: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
    json!({
        "name": REQUEST_INPUT,
        "description": "Ask the user a question and wait for a text answer.",
        "inputSchema": {
            "type":"object", "required":["question"], "additionalProperties":false,
            "properties":{
                "question":{"type":"string","pattern":r"\S"},
                "options":{"type":"array","items":{"type":"string","minLength":1}}
            }
        }
    })
});

pub(crate) const ARTIFACT_LIST: &str = "artifact_list";
pub(crate) const ARTIFACT_INFO: &str = "artifact_info";
pub(crate) const ARTIFACT_READ: &str = "artifact_read";
pub(crate) const ARTIFACT_CREATE: &str = "artifact_create";
pub(crate) const ARTIFACT_PUBLISH: &str = "artifact_publish";
pub(crate) const ARTIFACT_DELETE: &str = "artifact_delete";

static LIST: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
    json!({
        "name": ARTIFACT_LIST,
        "description": "List attached inputs first, then outputs in publication order. Use these fields for artifact_info or artifact_read. Continue at nextOffset until null.",
        "inputSchema": {"type":"object","additionalProperties":false,"properties":{
            "artifact":{"type":"string","minLength":1},
            "offset":{"type":"integer","minimum":0},
            "limit":{"type":"integer","minimum":1,"maximum":100}
        }}
    })
});
static INFO: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
    json!({
        "name": ARTIFACT_INFO,
        "description": "Get artifact metadata. Set input=true for attached inputs only.",
        "inputSchema": {"type":"object","required":["artifact","version"],"additionalProperties":false,"properties":{
            "artifact":{"type":"string","minLength":1},
            "input":{"type":"boolean"}, "version":{"type":"integer","minimum":0}
        }}
    })
});
static CREATE: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
    json!({
        "name": ARTIFACT_CREATE,
        "description":"Publish a new artifact version in this task. Strings are UTF-8 text, other data is JSON. Returns the new id and version.",
        "inputSchema":{"type":"object","required":["artifact","data"],"additionalProperties":false,"properties":{
            "artifact":{"type":"string","minLength":1,"maxLength":512},
            "data":{"type":["string","object","array","number","boolean","null"]}
        }}
    })
});
static PUBLISH: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
    json!({
        "name": ARTIFACT_PUBLISH,
        "description":"Share one exact output version of this task with its A2A caller on successful completion. Inputs cannot be shared.",
        "inputSchema":{"type":"object","required":["artifact","version"],"additionalProperties":false,"properties":{
            "artifact":{"type":"string","minLength":1,"maxLength":512},
            "version":{"type":"integer","minimum":0}
        }}
    })
});
static DELETE: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
    json!({
        "name": ARTIFACT_DELETE,
        "description":"Permanently delete one unused version by its exact UUID in this context. Results of unfinished tasks are protected.",
        "inputSchema":{"type":"object","required":["id"],"additionalProperties":false,"properties":{
            "id":{"type":"string","minLength":36,"maxLength":36}
        }}
    })
});
static READ: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
    json!({
        "name": ARTIFACT_READ,
        "description": "Read a UTF-8 text or JSON artifact. Set input=true for attached inputs only. Offset and length are bytes. Continue at nextOffset until null.",
        "inputSchema": {
            "type":"object","required":["artifact","version"],"additionalProperties":false,
            "properties":{
                "artifact":{"type":"string","minLength":1},
                "input":{"type":"boolean"}, "version":{"type":"integer","minimum":0},
                "offset":{"type":"integer","minimum":0},
                "length":{"type":"integer","minimum":4,"maximum":4096}
            }
        }
    })
});

pub(crate) fn page(
    rows: impl Iterator<Item = Value>,
    offset: usize,
    limit: usize,
    budget: usize,
) -> Option<Value> {
    let mut rows = rows.skip(offset).peekable();
    let mut items = Vec::new();
    let mut left = budget.saturating_sub(
        json!({"items":[],"nextOffset":usize::MAX})
            .to_string()
            .len(),
    );
    while items.len() < limit {
        let Some(item) = rows.peek() else { break };
        let cost = item.to_string().len() + usize::from(!items.is_empty());
        if cost > left {
            if items.is_empty() {
                return None;
            }
            break;
        }
        left -= cost;
        items.push(rows.next().unwrap());
    }
    let next = rows.next().map(|_| offset + items.len());
    Some(json!({"items":items, "nextOffset":next}))
}

pub(crate) fn builtin(id: &str) -> Option<&'static Value> {
    match id {
        REQUEST_INPUT => Some(&INPUT),
        ARTIFACT_LIST => Some(&LIST),
        ARTIFACT_INFO => Some(&INFO),
        ARTIFACT_READ => Some(&READ),
        ARTIFACT_CREATE => Some(&CREATE),
        ARTIFACT_PUBLISH => Some(&PUBLISH),
        ARTIFACT_DELETE => Some(&DELETE),
        id if memory::ALL.contains(&id) => Some(memory::definition(id)),
        _ => None,
    }
}

pub(crate) fn validate_names(
    names: &[String],
    known: impl Fn(&str) -> bool,
    owner: &str,
) -> Result<()> {
    let mut seen = BTreeSet::new();
    for name in names {
        ensure!(known(name), "unknown tool '{name}' in {owner}");
        ensure!(seen.insert(name), "duplicate tool '{name}' in {owner}");
    }
    Ok(())
}

pub(crate) fn resolve(
    items: Vec<Declaration>,
    modules: &BTreeMap<String, Arc<Module>>,
    groups: &BTreeMap<String, crate::instance::InstanceGroup>,
    clients: &BTreeMap<String, spore_http::ClientOptions>,
    config_dir: &std::path::Path,
) -> Result<Registry> {
    let mut pool = mcp::client::Pool::new(config_dir);
    let mut tools = Registry::new();
    for item in items {
        let id = item.id;
        ensure!(builtin(&id).is_none(), "reserved agent tool '{id}'");
        ensure!(llm::function_name(&id).is_ok(), "invalid tool ID '{id}'");
        ensure!(!tools.contains_key(&id), "duplicate tool '{id}'");
        let (handler, contract) = if let Some(connection) = &item.mcp {
            ensure!(
                item.capabilities.is_none()
                    && item.context.is_empty()
                    && item.handler.is_none()
                    && item.input_schema.is_none(),
                "MCP tool '{id}' cannot declare a local handler, context, capabilities or input_schema"
            );
            (connection.tool.clone(), None)
        } else {
            ensure!(
                item.http_client.is_none(),
                "http_client requires MCP for tool '{id}'"
            );
            let schema = item
                .input_schema
                .with_context(|| format!("missing input_schema for tool '{id}'"))?;
            (
                item.handler.unwrap_or_default(),
                Some(Contract::new(&id, schema, item.description.as_deref())?),
            )
        };
        let target = match (item.module, item.instance, item.mcp) {
            (Some(name), None, None) => {
                let module = modules
                    .get(&name)
                    .with_context(|| format!("unknown module '{name}' for tool '{id}'"))?;
                let js = module.js.handler(item.capabilities, Default::default())?;
                Target::Module(module.clone(), js)
            }
            (None, Some(name), None) => {
                let group = groups
                    .get(&name)
                    .with_context(|| format!("unknown instance group '{name}' for tool '{id}'"))?;
                ensure!(
                    group.scale.min == 1 && group.scale.max == 1,
                    "tool '{id}' requires min = max = 1 for group '{name}'"
                );
                ensure!(
                    item.capabilities.is_none(),
                    "configure capabilities on instance '{name}' for tool '{id}'"
                );
                Target::Instance(name)
            }
            (None, None, Some(connection)) => Target::Mcp(Box::new(
                connection
                    .resolve(item.http_client, item.description, clients, &mut pool)
                    .with_context(|| format!("MCP tool '{id}'"))?,
            )),
            _ => anyhow::bail!("tool '{id}' requires exactly one of module, instance or mcp"),
        };
        ensure!(!handler.trim().is_empty(), "empty handler for tool '{id}'");
        let mut context = item.context;
        if item.annotations.sensitive {
            context.remove(&ContextField::Emit);
        }
        let limit = item.max_concurrent.unwrap_or(4);
        let timeout = item.timeout_ms.unwrap_or(30000);
        ensure!(
            (1..=Semaphore::MAX_PERMITS).contains(&limit) && timeout > 0,
            "invalid limits for tool '{id}'"
        );
        tools.insert(
            id,
            Tool {
                target,
                handler,
                context,
                annotations: item.annotations,
                contract: tokio::sync::OnceCell::new_with(contract),
                require_approval: item.approval == Approval::Always,
                tool_hooks: item.hooks.resolve(modules)?,
                timeout: Duration::from_millis(timeout.into()),
                slots: Semaphore::new(limit),
            },
        );
    }
    Ok(tools)
}

#[derive(Clone)]
pub(crate) enum Selection {
    Instance(Arc<BTreeSet<String>>),
    Agent {
        ids: Arc<[String]>,
        executor: Access,
        hooks: Arc<[Hook]>,
        approval_tools: Arc<BTreeSet<String>>,
    },
}

fn task_allows(task: &RegisteredTask, access: &Access, id: &str) -> bool {
    if !task.task.tools.iter().any(|name| name == id) {
        return false;
    }
    match id {
        ARTIFACT_CREATE => task.can_access(access, "view") && task.can_access(access, "emit"),
        ARTIFACT_PUBLISH => {
            task.output_modes.get().is_some()
                && task.executor_id() == task.task.owner_id
                && task.can_access(access, "view")
                && task.can_access(access, "emit")
        }
        ARTIFACT_DELETE => {
            task.executor_id() == task.task.owner_id
                && task.can_access(access, "view")
                && task.can_access(access, "delete")
        }
        _ => true,
    }
}

impl Selection {
    pub(crate) fn tool_hooks<'a>(
        &'a self,
        tool: Option<&'a Tool>,
        task: Option<&'a RegisteredTask>,
        after: bool,
    ) -> impl Iterator<Item = &'a Hook> + Clone {
        let local = tool.map_or(&[][..], |t| &*t.tool_hooks);
        let agent = match self {
            Selection::Agent { hooks, .. } => &**hooks,
            Selection::Instance(_) => &[],
        };
        let selected = task.map_or(&[][..], |t| t.hooks.as_slice());
        let (first, last) = if after {
            (selected, local)
        } else {
            (local, selected)
        };
        first.iter().chain(agent).chain(last)
    }

    pub(crate) fn tool_event(
        &self,
        tool: Option<&Tool>,
        id: &str,
        args: &Value,
        task: Option<&RegisteredTask>,
        call_id: &str,
        access: &Access,
        queue: &Queue,
    ) -> (Value, Option<Observers>) {
        let task_id = task.map(|t| t.task.id.as_str());
        let mut event = json!({
            "name":"beforeTool", "phase":"before", "id":format!("{call_id}:beforeTool"),
            "callId":call_id, "tool":{"id":id},
            "executionId":task_id.unwrap_or(call_id), "subject":access.subject,
            "timestamp":now(),
            "metadata":{}
        });
        let sensitive = memory::ALL.contains(&id) || tool.is_some_and(|t| t.annotations.sensitive);
        if sensitive {
            event["sensitive"] = true.into();
        } else {
            event["arguments"] = args.clone();
        }
        if let Selection::Agent { executor, .. } = self {
            event["agent"] =
                json!({"id":executor.subject.strip_prefix("agent:").expect("agent executor")});
        }
        if let Some(task) = task_id {
            event["task"] = json!({"id":task});
        }
        let after = Observers::prepare(
            Point::AfterTool,
            self.tool_hooks(tool, task, true),
            call_id,
            &event,
            access,
            queue,
        );
        // Only checks need the original arguments of a sensitive call.
        if sensitive {
            event["arguments"] = args.clone();
        }
        (event, after)
    }

    pub fn contains(&self, id: &str) -> bool {
        match self {
            Self::Instance(ids) => ids.contains(id),
            Self::Agent { ids, .. } => ids.iter().any(|name| name == id),
        }
    }

    pub(crate) fn access(&self, caller: &Access) -> Access {
        match self {
            Self::Instance(_) => caller.clone(),
            Self::Agent { executor, .. } => caller.delegate(executor),
        }
    }

    fn callable(&self, access: &Access, id: &str) -> bool {
        access.enforce("tool", id, "call")
            && (matches!(self, Self::Instance(_)) || access.enforce("tool", id, "view"))
    }

    pub fn definitions<'a>(
        &'a self,
        caller: &Access,
        registry: &'a Registry,
    ) -> Vec<(&'a str, Option<&'a Value>)> {
        self.definitions_for(caller, registry, None)
    }

    pub(crate) fn definitions_for<'a>(
        &'a self,
        caller: &Access,
        registry: &'a Registry,
        task: Option<&RegisteredTask>,
    ) -> Vec<(&'a str, Option<&'a Value>)> {
        let Self::Agent { ids, .. } = self else {
            return Vec::new();
        };
        let access = self.access(caller);
        ids.iter()
            .filter(|id| {
                self.callable(&access, id) && task.is_none_or(|t| task_allows(t, &access, id))
            })
            .filter_map(|id| {
                let definition = if let Some(definition) = builtin(id) {
                    Some(definition)
                } else {
                    registry
                        .get(id)?
                        .contract
                        .get()
                        .map(|contract| &contract.definition)
                };
                Some((id.as_str(), definition))
            })
            .collect()
    }
}

#[derive(Clone)]
enum Route {
    Registry(Instances),
    Bound {
        endpoint: Option<instances::Endpoint>,
        deadline: Instant,
    },
}

#[derive(Clone)]
pub(crate) struct Calls {
    pub result_limit: Option<usize>,
    pub registry: Arc<Registry>,
    pub allowed: Selection,
    root: PathBuf,
    channels: bindings::Registry,
    resources: Resources,
    stop: watch::Receiver<bool>,
    notifications: Queue,
    route: Route,
}

impl crate::Runtime {
    pub(crate) fn tool_calls(
        &self,
        allowed: Selection,
        resources: &Resources,
        stop: &watch::Receiver<bool>,
    ) -> Calls {
        Calls {
            result_limit: None,
            registry: self.config.tools.clone(),
            allowed,
            root: self.config.module_dir.clone(),
            channels: self.published_channels.clone(),
            resources: resources.clone(),
            stop: stop.clone(),
            notifications: self.call_notifications.clone(),
            route: Route::Registry(self.tool_instances.clone()),
        }
    }
}

// Both the response and observers must survive an approval wait without entering the journal.
#[derive(Default)]
pub(crate) struct Interception {
    pub after: Option<Observers>,
    response: Option<Value>,
}

impl Interception {
    pub(crate) fn has_response(&self) -> bool {
        self.response.is_some()
    }

    pub fn finish(self, result: &Result<Output, SporeError>) -> Option<Observers> {
        let mut hook = self.after?;
        hook.outcome(
            result
                .as_ref()
                .map(|o| (&o.value, o.outcome))
                .map_err(|e| e.code.as_ref()),
        );
        Some(hook)
    }
}

pub(crate) enum CallResult {
    Ready(Output),
    Input,
    Approval(String),
}

pub(crate) struct Output {
    pub call_id: String,
    pub value: Value,
    pub outcome: &'static str,
}

impl Calls {
    pub async fn definition(&self, id: &str) -> Result<&Value, SporeError> {
        self.registry[id].definition(id, &self.resources).await
    }

    pub async fn call(
        self,
        id: &str,
        args: Value,
        task_id: Option<&str>,
    ) -> Result<Output, SporeError> {
        let mut hooks = Interception::default();
        let result = self
            .call_with_id(
                id,
                &args,
                task_id,
                Self::next_id(),
                &mut hooks,
                async || Ok(()),
            )
            .await
            .and_then(|result| match result {
                CallResult::Ready(output) => Ok(output),
                _ => Err(SporeError::new(
                    "ToolError",
                    "TOOL_ACCESS_DENIED",
                    "tool",
                    "No approval channel",
                )),
            });
        if let Some(hook) = hooks.finish(&result) {
            hook.dispatch(&self.root, &self.channels, &self.resources, &self.stop)
                .await;
        }
        result.map_err(|mut error| {
            if error.code == "TOOL_INVALID_RESULT" && task_id.is_none() {
                error.code = "TOOL_EXECUTION_FAILED".into();
                error.message = format!("tool '{id}': {}", error.code);
            }
            error
        })
    }

    pub fn next_id() -> String {
        format!("call-{}", uuid::Uuid::new_v4())
    }

    // Arm observers before waiting for capacity, but poll checks only after admission.
    fn prepare_hooks<'a>(
        &'a self,
        id: &'a str,
        args: &Value,
        task: Option<&'a RegisteredTask>,
        call_id: &str,
        scope: &'a ExecutionContext,
        hooks: &'a mut Interception,
    ) -> impl Future<Output = Result<Option<String>>> + use<'a> {
        let tool = self.registry.get(id);
        let handlers = self.allowed.tool_hooks(tool, task, false);
        let agent_requires = matches!(&self.allowed, Selection::Agent {approval_tools,..} if approval_tools.contains(id));
        let approval = task.and_then(|t| {
            t.approvals
                .borrow()
                .last()
                .filter(|a| a.event.data["callId"] == call_id)
                .cloned()
        });
        let approved = approval.as_ref().is_some_and(|item| item.consume(id, args));
        let required = agent_requires
            || task.is_some_and(|t| t.task.request.require_approval)
            || tool.is_some_and(|t| t.require_approval);
        let event = (approval.is_none()
            && handlers
                .clone()
                .any(|h| matches!(h.point, Point::BeforeTool | Point::AfterTool)))
        .then(|| {
            let (event, after) = self.allowed.tool_event(
                tool,
                id,
                args,
                task,
                call_id,
                &scope.access,
                &self.notifications,
            );
            hooks.after = after;
            event
        });
        async move {
            let authorized = || {
                self.allowed.callable(&scope.access, id)
                    && task.is_none_or(|t| task_allows(t, &scope.access, id))
            };
            ensure!(authorized(), "tool access denied");
            if approval.is_some() {
                ensure!(approved, "invalid or consumed tool approval");
                return Ok(None);
            }
            let mut reasons = Vec::new();
            if let Some(event) = event {
                for hook in handlers.filter(|h| h.point == Point::BeforeTool) {
                    let mut resources = self.resources.clone();
                    resources.execution = scope.clone();
                    let proposal = hook
                        .run(
                            &self.root,
                            &self.channels,
                            resources,
                            self.stop.clone(),
                            Some(&event),
                        )
                        .await?;
                    ensure!(authorized(), "tool access denied");
                    if let Some(proposal) = proposal {
                        match proposal {
                            Proposal::Approval(reason) => reasons.push(reason),
                            Proposal::Response(value) => {
                                ensure!(
                                    id != REQUEST_INPUT || value.is_string(),
                                    "input response must be text"
                                );
                                if let Some(previous) = &hooks.response {
                                    ensure!(previous == &value, "conflicting tool responses");
                                } else {
                                    hooks.response = Some(value);
                                }
                            }
                        }
                    }
                }
            }
            if !reasons.is_empty() {
                Ok(Some(reasons.join("\n")))
            } else if required {
                Ok(Some("Confirmation required".into()))
            } else {
                Ok(None)
            }
        }
    }

    pub async fn call_with_id(
        &self,
        id: &str,
        args: &Value,
        task_id: Option<&str>,
        call_id: String,
        hooks: &mut Interception,
        on_start: impl AsyncFnOnce() -> Result<(), SporeError>,
    ) -> Result<CallResult, SporeError> {
        let failure = |code: std::borrow::Cow<'static, str>| {
            let message = format!("tool '{id}': {code}");
            let mut error = SporeError::new("ToolError", code, "tool", message);
            error.details = json!({"toolId":id,"callId":call_id});
            error
        };
        let fail = |code: &'static str| failure(code.into());
        let mut parent = ExecutionContext::current();
        parent.access = self.allowed.access(&parent.access);
        if !self.allowed.contains(id) || !self.allowed.callable(&parent.access, id) {
            return Err(fail("TOOL_ACCESS_DENIED"));
        };
        // The grant may change while waiting for capacity, hooks or an endpoint.
        let on_start = async || {
            if !self.allowed.callable(&parent.access, id) {
                return Err(fail("TOOL_ACCESS_DENIED"));
            }
            on_start().await?;
            if !self.allowed.callable(&parent.access, id) {
                return Err(fail("TOOL_ACCESS_DENIED"));
            }
            Ok(())
        };
        let store = self.resources.agents.store.clone();
        let task = if let Some(task_id) = task_id {
            let denied = || fail("TOOL_ACCESS_DENIED");
            let Selection::Agent { executor, .. } = &self.allowed else {
                return Err(denied());
            };
            let id_agent = executor.subject.strip_prefix("agent:").ok_or_else(denied)?;
            let Some(record) = self
                .resources
                .agents
                .task_for_executor(id_agent, parent.access.initiator(), task_id)
                .await?
            else {
                return Err(denied());
            };
            if !task_allows(&record, &parent.access, id) {
                return Err(denied());
            }
            Some(record)
        } else {
            None
        };
        let responded = |value| {
            CallResult::Ready(Output {
                call_id: call_id.clone(),
                value,
                outcome: "responded",
            })
        };
        if builtin(id).is_some() {
            let Some(task) = task else {
                return Err(fail("TOOL_ACCESS_DENIED"));
            };
            if memory::ALL.contains(&id) && !memory::valid(id, args) {
                return Err(fail("TOOL_INVALID_ARGUMENTS"));
            }
            if memory::WRITE.contains(&id) {
                let resource = args["memory"].as_str().unwrap();
                let view = self
                    .resources
                    .agents
                    .readable_memory(&task, resource)
                    .await?;
                if !view.is_some_and(|v| memory::permits(&v, resource, id)) {
                    return Err(fail("TOOL_ACCESS_DENIED"));
                }
            }
            let reason = self
                .prepare_hooks(id, args, Some(&task), &call_id, &parent, hooks)
                .await
                .map_err(|_| fail("TOOL_ACCESS_DENIED"))?;
            if let Some(reason) = reason {
                return Ok(CallResult::Approval(reason));
            }
            if let Some(value) = hooks.response.take() {
                return Ok(responded(value));
            }
            if id == REQUEST_INPUT {
                return Ok(CallResult::Input);
            }
            if task.outcome().is_some() {
                return Err(fail("TOOL_CANCELLED"));
            }
            on_start().await?;
            if let Some(after) = &mut hooks.after {
                after.started = true;
            }
            let value = if memory::ALL.contains(&id) {
                self.memory_tool(id, &task, args, &parent.access)
                    .await
                    .map_err(|error| match error.code.as_ref() {
                        "DATABASE_OUTCOME_UNKNOWN" => fail("UNKNOWN_TOOL_RESULT"),
                        "ACCESS_DENIED" => fail("TOOL_ACCESS_DENIED"),
                        _ => error,
                    })
            } else {
                self.resources
                    .agents
                    .artifact_tool(id, &task, args, &call_id, self.result_limit)
                    .await
            }
            .map_err(|e| failure(e.code))?;
            return Ok(CallResult::Ready(Output {
                call_id,
                value,
                outcome: "success",
            }));
        }
        let tool = self
            .registry
            .get(id)
            .ok_or_else(|| fail("TOOL_ACCESS_DENIED"))?;
        let deadline = match &self.route {
            Route::Registry(_) => Instant::now() + tool.timeout,
            Route::Bound { deadline, .. } => *deadline,
        };
        let scope = parent.child(Some(deadline));
        let stopped = |reason| {
            fail(match reason {
                crate::execution::Stop::Deadline => "TOOL_TIMEOUT",
                crate::execution::Stop::Cancelled => "TOOL_CANCELLED",
            })
        };
        if !args.is_object() {
            return Err(fail("TOOL_INVALID_ARGUMENTS"));
        }
        let contract = match tool.contract.get() {
            Some(contract) => contract,
            None => scope
                .run(tool.load(id, &self.resources))
                .await
                .map_err(stopped)?
                .map_err(fail)?,
        };
        if !contract.validator.is_valid(args) {
            return Err(fail("TOOL_INVALID_ARGUMENTS"));
        }
        // Bind before waiting for a slot. A restarted instance must never receive this call.
        let endpoint = match &tool.target {
            Target::Instance(group) => match &self.route {
                Route::Registry(instances) => instances.get(group),
                Route::Bound { endpoint, .. } => endpoint.clone(),
            },
            _ => None,
        };
        let checks = self.prepare_hooks(id, args, task.as_deref(), &call_id, &scope, hooks);
        let _slot = scope
            .run(tool.slots.acquire())
            .await
            .map_err(stopped)?
            .expect("tool semaphore never closes");
        if let Some(reason) = checks.await.map_err(|_| fail("TOOL_ACCESS_DENIED"))? {
            if task.is_some() {
                return Ok(CallResult::Approval(reason));
            }
            return Err(fail("TOOL_ACCESS_DENIED"));
        }
        if task.as_ref().is_some_and(|t| t.outcome().is_some()) {
            return Err(fail("TOOL_CANCELLED"));
        }
        if let Some(value) = hooks.response.take() {
            return Ok(responded(value));
        }
        if let Target::Mcp(remote) = &tool.target {
            let headers = contract.mirrors.headers(args).map_err(fail)?;
            let ready = scope
                .run(remote.reserve(&self.resources))
                .await
                .map_err(stopped)?
                .map_err(fail)?;
            on_start().await?;
            if let Some(after) = &mut hooks.after {
                after.started = true;
            }
            let value = scope
                .run(Box::pin(ready.call(
                    &tool.handler,
                    args,
                    headers,
                    contract.output.as_ref(),
                )))
                .await
                .map_err(stopped)?
                .map_err(fail)?;
            return Ok(CallResult::Ready(Output {
                call_id,
                value,
                outcome: "success",
            }));
        }
        let call = std::rc::Rc::new(bindings::tool::Call {
            id: call_id.clone(),
            task,
            store,
            scope: scope.clone(),
        });
        let Target::Module(module, js) = &tool.target else {
            let endpoint = endpoint.ok_or_else(|| fail("TOOL_UNAVAILABLE"))?;
            let result = scope
                .run(async {
                    let ready = endpoint.reserve(&tool.handler).await.map_err(fail)?;
                    on_start().await?;
                    if let Some(after) = &mut hooks.after {
                        after.started = true;
                    }
                    ready.invoke(args, &tool.context, &call).await.map_err(fail)
                })
                .await;
            let value = match result {
                Err(crate::execution::Stop::Deadline) => return Err(fail("TOOL_TIMEOUT")),
                Err(crate::execution::Stop::Cancelled) => return Err(fail("TOOL_CANCELLED")),
                Ok(_) if Instant::now() >= deadline => return Err(fail("TOOL_TIMEOUT")),
                Ok(value) => value?,
            };
            return Ok(CallResult::Ready(Output {
                call_id,
                value,
                outcome: "success",
            }));
        };
        // Let the executor observe its deadline and finish resource cleanup.
        let mut resources = self.resources.clone();
        resources.execution = scope;
        let executor = Executor::for_module(
            &self.root,
            module,
            js,
            &Default::default(),
            self.stop.clone(),
            bindings::ChannelAccess {
                id: InstanceId::next(),
                channels: self.channels.clone(),
            },
            resources,
        )
        .await
        .map_err(|_| fail("TOOL_EXECUTION_FAILED"))?;
        // Module evaluation can already have side effects.
        on_start().await?;
        let result = executor
            .call_json(&tool.handler, args, |ctx| {
                let context = bindings::tool::context(&tool.context, &call, ctx)?;
                if let Some(after) = &mut hooks.after {
                    after.started = true;
                }
                Ok(context)
            })
            .await;
        if Instant::now() >= deadline {
            return Err(fail("TOOL_TIMEOUT"));
        }
        match result {
            Ok(Some(value)) => Ok(CallResult::Ready(Output {
                call_id,
                value,
                outcome: "success",
            })),
            Err(e) => Err(fail(
                match e.downcast_ref::<SporeError>().map(|e| e.code.as_ref()) {
                    Some("JS_EXECUTION_TIMEOUT") => "TOOL_TIMEOUT",
                    Some("TOOL_INVALID_RESULT") => "TOOL_INVALID_RESULT",
                    _ => "TOOL_EXECUTION_FAILED",
                },
            )),
            _ => Err(fail("TOOL_CANCELLED")),
        }
    }
}
