use crate::errors::ToolError;
mod calls;
mod instances;
pub(crate) use calls::Calls;
use calls::Route;
mod mcp;
pub(crate) mod memory;
pub(crate) mod worker;
use crate::Result;
use crate::{
    access::Access,
    agents::events::RegisteredTask,
    bindings::{self, Resources},
    errors::SporeError,
    execution::ExecutionContext,
    executor::hooks::Hook,
    module::{JsOptions, Module},
};
pub(crate) use instances::{Inbox, Instances};

use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Semaphore;

pub(crate) use agent::tools::{
    Annotations, CallResult, ContextField, Input, Interception, Output, REQUEST_INPUT, Selection,
    builtin, next_id, page,
};

pub use mcp::client::{Connection as McpConnection, Pool as McpPool, Remote};

pub enum Target {
    Module(Arc<Module>, JsOptions),
    Instance(String),
    Mcp(Box<Remote>),
}

struct Contract {
    input: Input,
    output: Option<jsonschema::Validator>,
    mirrors: mcp::client::Mirrors,
    mcp_signature: Option<String>,
}

impl From<Input> for Contract {
    fn from(input: Input) -> Self {
        Self {
            input,
            output: None,
            mirrors: Default::default(),
            mcp_signature: None,
        }
    }
}

pub struct Builder {
    pub target: Target,
    pub handler: String,
    pub context: BTreeSet<ContextField>,
    pub annotations: Annotations,
    pub input: Option<Input>,
    pub require_approval: bool,
    pub hooks: Arc<[Hook]>,
    pub timeout: Duration,
    pub max_concurrent: usize,
}

impl Builder {
    pub fn build(mut self, id: &str) -> Result<Tool> {
        if self.handler.trim().is_empty() {
            return Err(crate::Error::Handler(format!(
                "empty handler for tool '{id}'"
            )));
        }
        if self.input.is_none() != matches!(self.target, Target::Mcp(_)) {
            return Err(crate::Error::SchemaSource(format!(
                "invalid schema source for tool '{id}'"
            )));
        }
        if !((1..=Semaphore::MAX_PERMITS).contains(&self.max_concurrent) && !self.timeout.is_zero())
        {
            return Err(crate::Error::ToolLimits(format!(
                "invalid limits for tool '{id}'"
            )));
        };
        if self.annotations.sensitive {
            self.context.remove(&ContextField::Emit);
        }
        Ok(Tool {
            target: self.target,
            handler: self.handler,
            context: self.context,
            annotations: self.annotations,
            require_approval: self.require_approval,
            tool_hooks: self.hooks,
            timeout: self.timeout,
            contract: tokio::sync::OnceCell::new_with(self.input.map(Contract::from)),
            slots: Semaphore::new(self.max_concurrent),
        })
    }
}

pub struct Tool {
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
        self.contract.get().map(|c| &c.input.definition)
    }

    pub fn publication_schema(&self) -> Result<&Value> {
        let local = self.local_definition().ok_or(crate::Error::Mirror)?;
        let schema = &local["inputSchema"];
        if !(mcp::client::Mirrors::parse(schema).is_ok_and(|fields| fields.is_empty())) {
            return Err(crate::Error::MirrorArguments);
        }
        Ok(schema)
    }

    async fn load(&self, id: &str, resources: &Resources) -> Result<&Contract, ToolError> {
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

    pub(crate) async fn definition(
        &self,
        id: &str,
        resources: &Resources,
    ) -> Result<&Value, SporeError> {
        tokio::time::timeout(self.timeout, self.load(id, resources))
            .await
            .unwrap_or(Err(ToolError::Timeout))
            .map(|c| &c.input.definition)
            .map_err(|code| {
                SporeError::new(
                    "ToolError",
                    code.to_string(),
                    "tool",
                    format!("tool '{id}': {code}"),
                )
            })
    }
}

pub type Registry = BTreeMap<String, Arc<Tool>>;

pub(crate) async fn shutdown(tools: &Registry) {
    futures_util::future::join_all(tools.values().filter_map(|tool| match &tool.target {
        Target::Mcp(remote) => Some(remote.shutdown()),
        _ => None,
    }))
    .await;
}

impl agent::tools::Descriptor for Tool {
    fn hook_policy(&self) -> Value {
        self.hook_policy()
    }
    fn local_definition(&self) -> Option<&Value> {
        self.local_definition()
    }
    fn mcp_signature(&self) -> Option<&str> {
        self.mcp_signature()
    }
    fn annotations(&self) -> Annotations {
        self.annotations
    }
    fn hooks(&self) -> &[Hook] {
        &self.tool_hooks
    }
    fn definition(&self) -> Option<&Value> {
        self.contract.get().map(|c| &c.input.definition)
    }
}
