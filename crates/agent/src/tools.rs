pub mod memory;

use crate::Result;
use crate::hooks::{Hook, Observers, Point, Queue, now};
use access::Access;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub struct Input {
    pub definition: Value,
    pub validator: jsonschema::Validator,
}

impl Input {
    pub fn new(id: &str, schema: Value, description: Option<&str>) -> Result<Self> {
        let validator = inference::llm::compile_schema(&schema)
            .map_err(|_| crate::Error::Schema(format!("invalid input_schema for tool '{id}': expected a JSON Schema object with resolvable local references")))?;
        let mut definition = json!({"name":id,"inputSchema":schema});
        if let Some(description) = description {
            definition["description"] = description.into();
        }

        Ok(Self {
            definition,
            validator,
        })
    }
}

pub type Registry = BTreeMap<String, Arc<dyn Descriptor + Send + Sync>>;

pub trait Descriptor {
    fn hook_policy(&self) -> Value;
    fn local_definition(&self) -> Option<&Value>;
    fn mcp_signature(&self) -> Option<&str>;
    fn annotations(&self) -> Annotations;
    fn hooks(&self) -> &[Hook];
    fn definition(&self) -> Option<&Value>;
}

use crate::registry::events::RegisteredTask;
impl RegisteredTask {
    pub fn allows_tool(&self, access: &Access, id: &str) -> bool {
        if !self.task.tools.iter().any(|name| name == id) {
            return false;
        }
        match id {
            ARTIFACT_CREATE => self.can_access(access, "view") && self.can_access(access, "emit"),
            ARTIFACT_PUBLISH => {
                self.output_modes.get().is_some()
                    && self.executor_id() == self.task.owner_id
                    && self.can_access(access, "view")
                    && self.can_access(access, "emit")
            }
            ARTIFACT_DELETE => {
                self.executor_id() == self.task.owner_id
                    && self.can_access(access, "view")
                    && self.can_access(access, "delete")
            }
            _ => true,
        }
    }
}

#[derive(Clone, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ContextField {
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
pub struct Annotations {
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

    pub fn for_tool(tools: &BTreeMap<String, Arc<impl Descriptor + ?Sized>>, id: &str) -> Self {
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
            tools.get(id).map(|t| t.annotations()).unwrap_or_default()
        }
    }
}

pub const REQUEST_INPUT: &str = "request_input";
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

pub const ARTIFACT_LIST: &str = "artifact_list";
pub const ARTIFACT_INFO: &str = "artifact_info";
pub const ARTIFACT_READ: &str = "artifact_read";
pub const ARTIFACT_CREATE: &str = "artifact_create";
pub const ARTIFACT_PUBLISH: &str = "artifact_publish";
pub const ARTIFACT_DELETE: &str = "artifact_delete";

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

pub fn page(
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

pub fn builtin(id: &str) -> Option<&'static Value> {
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

pub fn validate_names(names: &[String], known: impl Fn(&str) -> bool, owner: &str) -> Result<()> {
    let mut seen = BTreeSet::new();
    for name in names {
        if !known(name) {
            return Err(crate::Error::UnknownTool(format!(
                "unknown tool '{name}' in {owner}"
            )));
        }
        if !seen.insert(name) {
            return Err(crate::Error::DuplicateTool(format!(
                "duplicate tool '{name}' in {owner}"
            )));
        }
    }
    Ok(())
}

#[derive(Clone)]
pub enum Selection {
    Instance(Arc<BTreeSet<String>>),
    Agent {
        ids: Arc<[String]>,
        executor: Access,
        hooks: Arc<[Hook]>,
        approval_tools: Arc<BTreeSet<String>>,
    },
}

impl Selection {
    pub fn tool_hooks<'a>(
        &'a self,
        tool: Option<&'a Arc<impl Descriptor + ?Sized>>,
        task: Option<&'a RegisteredTask>,
        after: bool,
    ) -> impl Iterator<Item = &'a Hook> + Clone {
        let local = tool.map_or(&[][..], |t| t.hooks());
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

    pub fn tool_event(
        &self,
        tool: Option<&Arc<impl Descriptor + ?Sized>>,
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
        let sensitive =
            memory::ALL.contains(&id) || tool.is_some_and(|t| t.annotations().sensitive);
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

    pub fn access(&self, caller: &Access) -> Access {
        match self {
            Self::Instance(_) => caller.clone(),
            Self::Agent { executor, .. } => caller.delegate(executor),
        }
    }

    pub fn callable(&self, access: &Access, id: &str) -> bool {
        access.enforce("tool", id, "call")
            && (matches!(self, Self::Instance(_)) || access.enforce("tool", id, "view"))
    }

    pub fn definitions<'a>(
        &'a self,
        caller: &Access,
        registry: &'a BTreeMap<String, Arc<impl Descriptor + ?Sized>>,
    ) -> Vec<(&'a str, Option<&'a Value>)> {
        self.definitions_for(caller, registry, None)
    }

    pub fn definitions_for<'a>(
        &'a self,
        caller: &Access,
        registry: &'a BTreeMap<String, Arc<impl Descriptor + ?Sized>>,
        task: Option<&RegisteredTask>,
    ) -> Vec<(&'a str, Option<&'a Value>)> {
        let Self::Agent { ids, .. } = self else {
            return Vec::new();
        };
        let access = self.access(caller);
        ids.iter()
            .filter(|id| {
                self.callable(&access, id) && task.is_none_or(|t| t.allows_tool(&access, id))
            })
            .filter_map(|id| {
                let definition = if let Some(definition) = builtin(id) {
                    Some(definition)
                } else {
                    registry.get(id)?.definition()
                };
                Some((id.as_str(), definition))
            })
            .collect()
    }
}

// Both the response and observers must survive an approval wait without entering the journal.
#[derive(Default)]
pub struct Interception {
    pub after: Option<Observers>,
    pub response: Option<Value>,
}

impl Interception {
    pub fn has_response(&self) -> bool {
        self.response.is_some()
    }

    pub fn finish(self, result: Result<&Output, &str>) -> Option<Observers> {
        let mut hook = self.after?;
        hook.outcome(result.map(|o| (&o.value, o.outcome)));
        Some(hook)
    }
}

pub enum CallResult {
    Ready(Output),
    Input,
    Approval(String),
}

pub struct Output {
    pub call_id: String,
    pub value: Value,
    pub outcome: &'static str,
}

pub fn next_id() -> String {
    format!("call-{}", uuid::Uuid::new_v4())
}
