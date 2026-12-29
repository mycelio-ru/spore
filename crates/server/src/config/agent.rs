use super::hooks::AgentHooks;
use super::{FsVolume, ModelConfig};
use crate::errors::{Error, Result};
use ::agent::tools;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Declaration {
    id: String,
    name: Option<String>,
    #[serde(default)]
    expose: Vec<super::http::Exposure>,
    description: Option<String>,
    #[serde(default)]
    context: ::agent::window::Settings,
    #[serde(default)]
    limits: ::agent::limits::Limits,
    model: Option<String>,
    instruction: Option<String>,
    a2a: Option<A2a>,
    tools: Option<Vec<String>>,
    #[serde(default)]
    hooks: AgentHooks,
    #[serde(default)]
    task_hooks: AgentHooks,
    #[serde(default)]
    approval: Approval,
    #[serde(default)]
    permissions: Permissions,
    #[serde(default)]
    agents: Vec<Target>,
    #[serde(default)]
    memory: Vec<super::memory::Binding>,
    input: Option<Input>,
    #[serde(default)]
    artifacts: Artifacts,
    #[serde(default)]
    tasks: Tasks,
    recovery: Option<Recovery>,
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    access: access::Grants,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recovery {
    volume: Option<String>,
    database: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct A2a {
    card_url: String,
    http_client: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    handler: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    id: String,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifacts {
    #[serde(default)]
    persist: bool,
    volume: Option<String>,
    max_versions: Option<std::num::NonZeroUsize>,
    max_count: Option<std::num::NonZeroUsize>,
    ttl: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tasks {
    max_count: Option<std::num::NonZeroUsize>,
    ttl: Option<String>,
}

fn retention_ttl(value: &str) -> Result<u64> {
    runtime::module::duration_ms(value)
        .filter(|ms| *ms > 0)
        .ok_or(Error::Ttl)
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Permissions {
    read_only: bool,
    allow_destructive: Option<bool>,
    allow_open_world: Option<bool>,
}

impl Permissions {
    fn allows(&self, a: tools::Annotations) -> bool {
        (!self.read_only || a.read_only)
            && (self.allow_destructive != Some(false) || !a.destructive())
            && (self.allow_open_world != Some(false) || !a.open_world)
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Approval {
    destructive: bool,
    open_world: bool,
    sensitive: bool,
    expensive: bool,
    timeout_ms: Option<std::num::NonZeroU32>,
    #[serde(rename = "on_timeout")]
    _on_timeout: Option<OnTimeout>,
}

impl Approval {
    fn requires(&self, a: tools::Annotations) -> bool {
        (self.destructive && a.destructive())
            || (self.open_world && a.open_world)
            || (self.sensitive && a.sensitive)
            || (self.expensive && a.expensive)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum OnTimeout {
    Reject,
}

pub use ::agent::registry::Settings as AgentConfig;

fn check_volume(id: &str, volumes: &BTreeMap<String, FsVolume>, kind: &str) -> Result<()> {
    let volume = volumes
        .get(id)
        .ok_or_else(|| Error::VolumeMissing(format!("unknown {kind} volume '{id}'")))?;
    if volume.read_only {
        return Err(Error::ReadOnly(format!(
            "{kind} volume '{id}' is read-only"
        )));
    }
    Ok(())
}

pub(super) fn resolve(
    items: Vec<Declaration>,
    models: &BTreeMap<String, ModelConfig>,
    clients: &BTreeMap<String, super::http::HttpClient>,
    tools: &runtime::tools::Registry,
    modules: &BTreeMap<String, Arc<runtime::module::Module>>,
    handlers: &mut runtime::Handlers,
    volumes: &BTreeMap<String, FsVolume>,
    databases: &BTreeMap<String, super::DatabaseConfig>,
    default_volume: Option<String>,
    assignments: &mut Vec<access::Assignment>,
) -> Result<(
    BTreeMap<String, AgentConfig>,
    BTreeMap<String, Vec<super::http::Exposure>>,
)> {
    let mut exposures = BTreeMap::new();
    if let Some(id) = &default_volume {
        check_volume(id, volumes, "artifact")?;
    }
    let mut agents = BTreeMap::new();
    for mut item in items {
        let id = item.id;
        if !item.limits.valid() {
            return Err(Error::Limits(format!("invalid limits for agent '{id}'")));
        }
        if !(!id.trim().is_empty() && !id.contains('*')) {
            return Err(Error::AgentId(format!("invalid agent id '{id}'")));
        }
        if agents.contains_key(&id) {
            return Err(Error::AgentDuplicate(format!("duplicate agent '{id}'")));
        }
        let mut approval_tools = BTreeSet::new();
        if !item.memory.is_empty() && !item.tools.as_ref().is_some_and(Vec::is_empty) {
            let names = item.tools.get_or_insert_default();
            for id in tools::memory::READ {
                if !names.iter().any(|name| name == id) {
                    names.push(id.to_owned());
                }
            }
        }
        if let Some(names) = &mut item.tools {
            tools::validate_names(
                names,
                |id| tools::builtin(id).is_some() || tools.contains_key(id),
                &format!("agent '{id}'"),
            )?;
            names.retain(|name| {
                let annotations = tools::Annotations::for_tool(tools, name);
                if !item.permissions.allows(annotations) {
                    return false;
                }
                if item.approval.requires(annotations) {
                    approval_tools.insert(name.clone());
                }
                true
            });
            if !(!names
                .iter()
                .any(|name| tools::memory::WRITE.contains(&name.as_str()))
                || item.memory.is_empty()
                || item.memory.iter().any(super::memory::Binding::writable))
            {
                return Err(Error::ArtifactsWritable(format!(
                    "agent '{id}' needs a read-write memory binding for memory mutations"
                )));
            };
        }
        let (a2a, window) = if let Some(remote) = item.a2a {
            if !item.memory.is_empty() {
                return Err(Error::RemoteOptions(format!(
                    "A2A agent '{id}' cannot declare local memory"
                )));
            }
            if !(item.model.is_none() && item.instruction.is_none() && item.tools.is_none()) {
                return Err(Error::RemoteTools(format!(
                    "A2A agent '{id}' cannot declare model, instruction or tools"
                )));
            }
            let card = ::http::service_url(&remote.card_url)
                .ok_or_else(|| Error::CardUrl(format!("invalid A2A card_url for '{id}'")))?;
            if let Some(name) = &remote.http_client {
                let client = clients.get(name).ok_or_else(|| {
                    Error::UnknownClient(format!("unknown http-client '{name}' for '{id}'"))
                })?;
                if !(client
                    .base_url
                    .as_ref()
                    .is_none_or(|base| base.origin() == card.origin()))
                {
                    return Err(Error::CardOrigin(format!(
                        "A2A card_url for '{id}' is outside http-client origin"
                    )));
                };
            }
            (
                Some(::agent::registry::a2a::Connection {
                    card,
                    http_client: remote.http_client,
                }),
                item.context
                    .resolve(None)
                    .ok_or_else(|| Error::Context(format!("invalid context for agent '{id}'")))?,
            )
        } else {
            if !(item
                .instruction
                .as_ref()
                .is_some_and(|s| !s.trim().is_empty()))
            {
                return Err(Error::EmptyInstruction(format!(
                    "empty instruction for agent '{id}'"
                )));
            };
            let name = item
                .model
                .as_ref()
                .ok_or_else(|| Error::MissingModel(format!("missing model for agent '{id}'")))?;
            let model = models.get(name).ok_or_else(|| {
                Error::AgentModel(format!("unknown model '{name}' for agent '{id}'"))
            })?;
            let ModelConfig::OpenAiChat(model) = model else {
                return Err(Error::ChatModel(format!(
                    "agent '{id}' requires an openai-chat model"
                )));
            };
            (
                None,
                AgentConfig::resolve_window(
                    &id,
                    item.context,
                    model,
                    item.tools.as_ref().is_some_and(|tools| !tools.is_empty()),
                )?,
            )
        };
        if let Some(recovery) = &item.recovery {
            match (&recovery.volume, &recovery.database) {
                (Some(name), None) => check_volume(name, volumes, "recovery")?,
                (None, Some(name)) => {
                    if !databases.contains_key(name) {
                        return Err(Error::RecoveryDatabase(format!(
                            "unknown recovery database '{name}'"
                        )));
                    }
                }
                _ => {
                    return Err(Error::RecoveryStorage(format!(
                        "agent '{id}' recovery requires exactly one of volume or database"
                    )));
                }
            }
        }
        if let Some(volume) = &item.artifacts.volume {
            check_volume(volume, volumes, "artifact")?;
        }
        if !(!item.artifacts.persist || item.artifacts.volume.is_some() || default_volume.is_some())
        {
            return Err(Error::AgentDatabase(format!(
                "agent '{id}' requires a configured volume to persist artifacts"
            )));
        };
        let mut targets = BTreeSet::new();
        for target in item.agents {
            if !targets.insert(target.id.clone()) {
                return Err(Error::TargetDuplicate(format!(
                    "duplicate agent target '{}' for '{id}'",
                    target.id
                )));
            }
        }
        let input_handler = item.input.map(|input| input.handler);
        if let Some(handler) = &input_handler {
            if !(handler != &id && targets.contains(handler)) {
                return Err(Error::InputHandler(format!(
                    "input handler for '{id}' must be another agent listed in agent.agents"
                )));
            }
        }
        let task_hooks = item.task_hooks.resolve(modules, handlers)?;
        for (index, hook) in task_hooks.iter().enumerate() {
            if hook.point.agent_lifecycle() {
                return Err(Error::HookPoint(format!(
                    "{} belongs in agent.hooks, not agent.task_hooks",
                    hook.point.name()
                )));
            }
            if task_hooks[..index]
                .iter()
                .any(|other| other.key() == hook.key())
            {
                return Err(Error::TaskHook(format!(
                    "duplicate task hook for agent '{id}'"
                )));
            };
        }
        assignments.push((id.clone(), item.roles, item.access));
        if !item.expose.is_empty() {
            exposures.insert(id.clone(), item.expose);
        }
        agents.insert(
            id,
            AgentConfig {
                name: item.name,

                context: item.context,
                approval_tools: Arc::new(approval_tools),
                approval_timeout_ms: item
                    .approval
                    .timeout_ms
                    .map_or(AgentConfig::DEFAULT_APPROVAL_TIMEOUT_MS, |t| t.get()),
                limits: item.limits,
                window,
                description: item.description,
                concurrency: item.context.concurrency,
                a2a,
                model: item.model.unwrap_or_default(),
                instruction: item.instruction.unwrap_or_default(),
                tools: item.tools,
                hooks: item.hooks.resolve(modules, handlers)?,
                task_hooks,
                agents: targets,
                memory: item.memory.into(),
                input_handler,
                persist_artifacts: item.artifacts.persist,
                recovery_volume: item.recovery.as_mut().and_then(|r| r.volume.take()),
                recovery_database: item.recovery.and_then(|r| r.database),
                task_retention: ::agent::registry::TaskRetention {
                    max_count: item.tasks.max_count.map(|n| n.get()),
                    ttl_ms: item.tasks.ttl.as_deref().map(retention_ttl).transpose()?,
                },
                artifact_volume: item.artifacts.volume.or_else(|| default_volume.clone()),
                retention: ::agent::registry::artifacts::Retention {
                    max_versions: item.artifacts.max_versions.map(|v| v.get()),
                    max_count: item.artifacts.max_count.map(|v| v.get()),
                    ttl_ms: item
                        .artifacts
                        .ttl
                        .as_deref()
                        .map(retention_ttl)
                        .transpose()?,
                },
            },
        );
    }
    for (id, agent) in &agents {
        for target in &agent.agents {
            if !agents.contains_key(target) {
                return Err(Error::TargetUnknown(format!(
                    "unknown agent target '{target}' for '{id}'"
                )));
            }
        }
    }
    Ok((agents, exposures))
}

pub(super) fn validate_access(
    agents: &BTreeMap<String, AgentConfig>,
    memories: &BTreeMap<String, super::memory::Declaration>,
    access: &access::AccessManager,
) -> Result<()> {
    for (id, agent) in agents {
        if let Some(remote) = &agent.a2a {
            if let Some(client) = &remote.http_client {
                if !access.agent(id).permitted("http-client", client, "request") {
                    return Err(Error::RequestDenied(format!(
                        "agent '{id}' lacks request permission for http-client '{client}'"
                    )));
                }
            }
            continue;
        }
        if !agent.memory.is_empty() {
            super::memory::validate(id, &agent.memory, memories, &access.agent(id))?;
        }
        if !access.agent(id).permitted("model", &agent.model, "run") {
            return Err(Error::RunDenied(format!(
                "agent '{id}' lacks run permission for model '{}'",
                agent.model
            )));
        }
    }
    Ok(())
}
