use super::{FsVolume, ModelConfig};
use crate::{
    access,
    executor::hooks::{AgentHooks, Hook},
    tools,
};
use anyhow::{Context, Result, ensure};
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
    let split = value
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(value.len());
    let (n, unit) = value.split_at(split);
    let factor = match unit {
        "ms" => 1,
        "s" => 1000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => anyhow::bail!("retention ttl requires ms, s, m, h or d"),
    };
    n.parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(factor))
        .filter(|ms| *ms > 0)
        .context("retention ttl requires a positive duration such as 30d")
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

pub struct AgentConfig {
    pub name: Option<String>,
    pub(super) expose: Vec<super::http::Exposure>,
    pub a2a: Option<crate::agents::a2a::Connection>,
    pub(crate) approval_timeout_ms: u32,
    pub(crate) approval_tools: Arc<BTreeSet<String>>,
    pub(crate) context: ::agent::window::Settings,
    pub window: ::agent::window::Window,
    pub limits: ::agent::limits::Limits,
    pub concurrency: ::agent::Concurrency,
    pub description: Option<String>,
    pub model: String,
    pub instruction: String,
    pub tools: Option<Vec<String>>,
    pub(crate) hooks: Arc<[Hook]>,
    pub(crate) task_hooks: Arc<[Hook]>,
    pub agents: BTreeSet<String>,
    pub(crate) memory: Arc<[super::memory::Binding]>,
    pub input_handler: Option<String>,
    pub recovery_volume: Option<String>,
    pub recovery_database: Option<String>,
    pub(crate) task_retention: crate::agents::TaskRetention,
    pub artifact_volume: Option<String>,
    pub persist_artifacts: bool,
    pub(crate) retention: crate::agents::artifacts::Retention,
}

impl AgentConfig {
    pub(crate) const DEFAULT_APPROVAL_TIMEOUT_MS: u32 = 3_600_000;
    pub(crate) fn resolve_window(
        id: &str,
        context: ::agent::window::Settings,
        model: &llm::Model,
        has_tools: bool,
    ) -> Result<::agent::window::Window> {
        let window = context
            .resolve(model.max_context_tokens)
            .with_context(|| format!("invalid context window for agent '{id}'"))?;
        ensure!(
            matches!(
                model.token_counting,
                llm::TokenCounting::Auto | llm::TokenCounting::Estimate
            ),
            "agent '{id}' requires auto or estimate token counting"
        );
        if has_tools {
            model
                .capabilities
                .check(
                    &[llm::Feature::Tools],
                    &Default::default(),
                    &Default::default(),
                )
                .with_context(|| format!("agent '{id}' requires tool support"))?;
        }
        Ok(window)
    }
}

fn check_volume(id: &str, volumes: &BTreeMap<String, FsVolume>, kind: &str) -> Result<()> {
    let volume = volumes
        .get(id)
        .with_context(|| format!("unknown {kind} volume '{id}'"))?;
    ensure!(!volume.read_only, "{kind} volume '{id}' is read-only");
    Ok(())
}

pub(super) fn resolve(
    items: Vec<Declaration>,
    models: &BTreeMap<String, ModelConfig>,
    clients: &BTreeMap<String, super::http::HttpClient>,
    tools: &tools::Registry,
    modules: &BTreeMap<String, Arc<crate::module::Module>>,
    volumes: &BTreeMap<String, FsVolume>,
    databases: &BTreeMap<String, super::DatabaseConfig>,
    default_volume: Option<String>,
    assignments: &mut Vec<access::Assignment>,
) -> Result<BTreeMap<String, AgentConfig>> {
    if let Some(id) = &default_volume {
        check_volume(id, volumes, "artifact")?;
    }
    let mut agents = BTreeMap::new();
    for mut item in items {
        let id = item.id;
        ensure!(item.limits.valid(), "invalid limits for agent '{id}'");
        ensure!(
            !id.trim().is_empty() && !id.contains('*'),
            "invalid agent id '{id}'"
        );
        ensure!(!agents.contains_key(&id), "duplicate agent '{id}'");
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
            ensure!(
                !names
                    .iter()
                    .any(|name| tools::memory::WRITE.contains(&name.as_str()))
                    || item.memory.is_empty()
                    || item.memory.iter().any(super::memory::Binding::writable),
                "agent '{id}' needs a read-write memory binding for memory mutations"
            );
        }
        let (a2a, window) = if let Some(remote) = item.a2a {
            ensure!(
                item.memory.is_empty(),
                "A2A agent '{id}' cannot declare local memory"
            );
            ensure!(
                item.model.is_none() && item.instruction.is_none() && item.tools.is_none(),
                "A2A agent '{id}' cannot declare model, instruction or tools"
            );
            let card = crate::http::service_url(&remote.card_url)
                .with_context(|| format!("invalid A2A card_url for '{id}'"))?;
            if let Some(name) = &remote.http_client {
                let client = clients
                    .get(name)
                    .with_context(|| format!("unknown http-client '{name}' for '{id}'"))?;
                ensure!(
                    client
                        .base_url
                        .as_ref()
                        .is_none_or(|base| base.origin() == card.origin()),
                    "A2A card_url for '{id}' is outside http-client origin"
                );
            }
            (
                Some(crate::agents::a2a::Connection {
                    card,
                    http_client: remote.http_client,
                }),
                item.context
                    .resolve(None)
                    .with_context(|| format!("invalid context for agent '{id}'"))?,
            )
        } else {
            ensure!(
                item.instruction
                    .as_ref()
                    .is_some_and(|s| !s.trim().is_empty()),
                "empty instruction for agent '{id}'"
            );
            let name = item
                .model
                .as_ref()
                .with_context(|| format!("missing model for agent '{id}'"))?;
            let model = models
                .get(name)
                .with_context(|| format!("unknown model '{name}' for agent '{id}'"))?;
            let ModelConfig::OpenAiChat(model) = model else {
                anyhow::bail!("agent '{id}' requires an openai-chat model");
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
                (None, Some(name)) => ensure!(
                    databases.contains_key(name),
                    "unknown recovery database '{name}'"
                ),
                _ => anyhow::bail!(
                    "agent '{id}' recovery requires exactly one of volume or database"
                ),
            }
        }
        if let Some(volume) = &item.artifacts.volume {
            check_volume(volume, volumes, "artifact")?;
        }
        ensure!(
            !item.artifacts.persist || item.artifacts.volume.is_some() || default_volume.is_some(),
            "agent '{id}' requires a configured volume to persist artifacts"
        );
        let mut targets = BTreeSet::new();
        for target in item.agents {
            ensure!(
                targets.insert(target.id.clone()),
                "duplicate agent target '{}' for '{id}'",
                target.id
            );
        }
        let input_handler = item.input.map(|input| input.handler);
        if let Some(handler) = &input_handler {
            ensure!(
                handler != &id && targets.contains(handler),
                "input handler for '{id}' must be another agent listed in agent.agents"
            );
        }
        let task_hooks = item.task_hooks.resolve(modules)?;
        for (index, hook) in task_hooks.iter().enumerate() {
            ensure!(
                !hook.point.agent_lifecycle(),
                "{} belongs in agent.hooks, not agent.task_hooks",
                hook.point.name()
            );
            ensure!(
                !task_hooks[..index]
                    .iter()
                    .any(|other| other.key() == hook.key()),
                "duplicate task hook for agent '{id}'"
            );
        }
        assignments.push((id.clone(), item.roles, item.access));
        agents.insert(
            id,
            AgentConfig {
                name: item.name,
                expose: item.expose,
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
                hooks: item.hooks.resolve(modules)?,
                task_hooks,
                agents: targets,
                memory: item.memory.into(),
                input_handler,
                persist_artifacts: item.artifacts.persist,
                recovery_volume: item.recovery.as_mut().and_then(|r| r.volume.take()),
                recovery_database: item.recovery.and_then(|r| r.database),
                task_retention: crate::agents::TaskRetention {
                    max_count: item.tasks.max_count.map(|n| n.get()),
                    ttl_ms: item.tasks.ttl.as_deref().map(retention_ttl).transpose()?,
                },
                artifact_volume: item.artifacts.volume.or_else(|| default_volume.clone()),
                retention: crate::agents::artifacts::Retention {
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
            ensure!(
                agents.contains_key(target),
                "unknown agent target '{target}' for '{id}'"
            );
        }
    }
    Ok(agents)
}
