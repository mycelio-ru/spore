use super::hooks::ToolHooks;
use crate::errors::{Error, Result};
use agent::tools::{Annotations, ContextField, Input, builtin};
use runtime::{
    Handlers,
    instance::InstanceGroup,
    module::{Capability, Module},
    tools::{Builder, McpConnection, McpPool, Registry, Target},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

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
pub(super) struct Declaration {
    id: String,
    module: Option<String>,
    instance: Option<String>,
    handler: Option<String>,
    mcp: Option<McpConnection>,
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

pub(super) fn resolve(
    items: Vec<Declaration>,
    modules: &BTreeMap<String, Arc<Module>>,
    handlers: &mut Handlers,
    groups: &BTreeMap<String, InstanceGroup>,
    clients: &BTreeMap<String, http::ClientOptions>,
    config_dir: &std::path::Path,
) -> Result<Registry> {
    let mut pool = McpPool::new(config_dir);
    let mut tools = Registry::new();
    for item in items {
        let id = item.id;
        if !builtin(&id).is_none() {
            return Err(Error::ReservedTool(format!("reserved agent tool '{id}'")));
        }
        if !inference::llm::function_name(&id).is_ok() {
            return Err(Error::ToolId(format!("invalid tool ID '{id}'")));
        }
        if tools.contains_key(&id) {
            return Err(Error::DuplicateTool(format!("duplicate tool '{id}'")));
        }
        let (handler, input) = if let Some(connection) = &item.mcp {
            if !(item.capabilities.is_none()
                && item.context.is_empty()
                && item.handler.is_none()
                && item.input_schema.is_none())
            {
                return Err(Error::McpLocal(format!(
                    "MCP tool '{id}' cannot declare a local handler, context, capabilities or input_schema"
                )));
            };
            (connection.tool.clone(), None)
        } else {
            if item.http_client.is_some() {
                return Err(Error::ToolClient(format!(
                    "http_client requires MCP for tool '{id}'"
                )));
            }
            let schema = item.input_schema.ok_or_else(|| {
                Error::SchemaMissing(format!("missing input_schema for tool '{id}'"))
            })?;
            let file = schema.as_str().filter(|s| !s.trim().is_empty())
                .ok_or_else(|| Error::SchemaPath(format!("tool '{id}': input_schema must be a path to a JSON file, move the inline schema to a file")))?;
            let path = config_dir.join(file);
            let load = || format!("tool '{id}' input_schema '{}'", path.display());
            let bytes = std::fs::read(&path)
                .map_err(|source| Error::SchemaFile(load(), Box::new(source.into())))?;
            let schema = serde_json::from_slice(&bytes)
                .map_err(|source| Error::SchemaFile(load(), Box::new(source.into())))?;
            let input = Input::new(&id, schema, item.description.as_deref())
                .map_err(|source| Error::SchemaFile(load(), Box::new(source.into())))?;
            (item.handler.unwrap_or_default(), Some(input))
        };
        let target = match (item.module, item.instance, item.mcp) {
            (Some(name), None, None) => {
                let module = modules.get(&name).ok_or_else(|| {
                    Error::ToolModule(format!("unknown module '{name}' for tool '{id}'"))
                })?;
                let js = module.js.handler(item.capabilities, Default::default())?;
                Target::Module(module.clone(), js)
            }
            (None, Some(name), None) => {
                let group = groups.get(&name).ok_or_else(|| {
                    Error::ToolGroup(format!("unknown instance group '{name}' for tool '{id}'"))
                })?;
                if !(group.scale.min == 1 && group.scale.max == 1) {
                    return Err(Error::ToolScale(format!(
                        "tool '{id}' requires min = max = 1 for group '{name}'"
                    )));
                }
                if item.capabilities.is_some() {
                    return Err(Error::ToolCapabilities(format!(
                        "configure capabilities on instance '{name}' for tool '{id}'"
                    )));
                }
                Target::Instance(name)
            }
            (None, None, Some(connection)) => Target::Mcp(Box::new(
                connection
                    .resolve(item.http_client, item.description, clients, &mut pool)
                    .map_err(|source| {
                        Error::McpTool(format!("MCP tool '{id}'"), Box::new(source))
                    })?,
            )),
            _ => {
                return Err(Error::ToolTarget(format!(
                    "tool '{id}' requires exactly one of module, instance or mcp"
                )));
            }
        };
        let tool = Builder {
            target,
            handler,
            context: item.context,
            annotations: item.annotations,
            input,
            require_approval: item.approval == Approval::Always,
            hooks: item.hooks.resolve(modules, handlers)?,
            timeout: Duration::from_millis(item.timeout_ms.unwrap_or(30_000).into()),
            max_concurrent: item.max_concurrent.unwrap_or(4),
        }
        .build(&id)?;
        tools.insert(id, Arc::new(tool));
    }
    Ok(tools)
}
