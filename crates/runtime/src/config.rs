mod agent;
pub use agent::AgentConfig;
mod database;
pub mod http;
pub(crate) mod memory;
mod model;
mod pipe;
pub(crate) mod signal;
pub use ::signal::graph::{AudioConfig, PcmFormat, SignalDeviceConfig};
pub use ::signal::processor::SignalProcessorConfig;
pub(crate) use database::parse_endpoint;
pub use database::{DatabaseAuthEnv, DatabaseConfig, DatabaseMode};
pub use model::{ModelConfig, ModelEngine, ModelProvider};

use crate::access;
use crate::instance::{InstanceGroup, Scale};
use crate::metrics::{Binding, Entity, MetricCatalog, SystemConfig};
use crate::module::Module;
use crate::scheduler::RestartConfig;
use anyhow::{Result, bail, ensure};
use channel::Buffer;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Default, Deserialize)]
struct RuntimeSettings {
    embedding_model: Option<String>,
    database: Option<toml::Value>,
    instance_threads: Option<std::num::NonZeroU32>,
    max_temporary_agents: Option<usize>,
    artifact_volume: Option<String>,
    #[serde(default)]
    module_dir: PathBuf,
}

#[derive(Deserialize)]
struct ModuleDeclaration {
    #[serde(flatten)]
    module: Module,
    #[serde(default)]
    metrics: Vec<Binding>,
}

#[derive(Deserialize)]
struct GroupConfig {
    #[serde(default)]
    tools: Vec<String>,
    #[serde(default)]
    hooks: crate::executor::hooks::InstanceHooks,
    #[serde(default)]
    js: crate::module::JsOptions,
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    access: access::Grants,
    #[serde(default)]
    metrics: Vec<Binding>,
    id: String,
    module: String,
    #[serde(default)]
    vars: Vec<toml::Table>,
    #[serde(default)]
    scheduler: Vec<SchedulerConfig>,
}

#[derive(Default, Deserialize)]
struct SchedulerConfig {
    #[serde(flatten)]
    scale: Scale,
    #[serde(default)]
    restart: RestartConfig,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct ConfigFile {
    access: access::Settings,
    agent: Vec<agent::Declaration>,
    role: Vec<access::Role>,
    principal: Vec<access::Principal>,
    runtime: RuntimeSettings,
    module: Vec<ModuleDeclaration>,
    system: SystemConfig,
    metrics: Option<toml::Value>,
    #[serde(flatten)]
    other: toml::Table,
    instance: Vec<GroupConfig>,
    channel: Vec<ChannelDeclaration>,
    #[serde(rename = "signal-processor")]
    signal_processors: Vec<SignalProcessorDeclaration>,
    #[serde(rename = "signal-device")]
    signal_devices: Vec<SignalDeviceConfig>,
    #[serde(rename = "audio-input")]
    audio_inputs: Vec<AudioConfig>,
    #[serde(rename = "audio-output")]
    audio_outputs: Vec<AudioConfig>,
    #[serde(rename = "signal-graph")]
    signal_graphs: Vec<signal::Declaration>,
    pipe: Vec<pipe::Declaration>,
    volume: Vec<VolumeConfig>,
    memory: Vec<memory::Declaration>,
    model: Vec<model::ModelDeclaration>,
    tool: Vec<crate::tools::Declaration>,
    mcp: Vec<http::Mcp>,
    database: Option<toml::Value>,
    #[serde(rename = "http-server")]
    http_servers: Vec<toml::Table>,
    #[serde(rename = "http-client")]
    http_clients: Vec<toml::Table>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Policy {
    #[default]
    Block,
    Drop,
}

#[derive(Deserialize)]
struct ChannelDeclaration {
    #[serde(rename = "type")]
    kind: Option<ChannelType>,
    #[serde(default)]
    metrics: Vec<Binding>,
    id: String,
    capacity: usize,
    #[serde(default)]
    policy: Policy,
    #[serde(default)]
    publish: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ChannelType {
    Message,
    Signal,
    Image,
    Tensor,
    Bytes,
}

impl ChannelType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Signal => "signal",
            Self::Image => "image",
            Self::Tensor => "tensor",
            Self::Bytes => "bytes",
        }
    }
}

pub struct ChannelConfig {
    pub kind: ChannelType,
    pub buffer: Buffer,
    pub publish: bool,
}

#[derive(Deserialize)]
struct VolumeConfig {
    #[serde(default)]
    metrics: Vec<Binding>,
    id: String,
    #[serde(default)]
    path: PathBuf,
    #[serde(default)]
    backend: Option<String>,
    #[serde(default)]
    read_only: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignalProcessorDeclaration {
    id: String,
    path: String,
    #[serde(default)]
    params: toml::Table,
}

pub struct FsVolume {
    pub path: PathBuf,
    pub read_only: bool,
}

pub struct Config {
    pub instance_threads: Option<std::num::NonZeroU32>,
    pub max_temporary_agents: usize,
    pub agents: BTreeMap<String, AgentConfig>,
    pub(crate) tools: Arc<crate::tools::Registry>,
    pub(crate) instance_tools: BTreeMap<String, Arc<std::collections::BTreeSet<String>>>,
    pub(crate) access: Arc<access::AccessManager>,
    pub(crate) config_dir: PathBuf,
    pub http_servers: Vec<Arc<http::HttpServer>>,
    pub http_clients: BTreeMap<String, http::HttpClient>,
    pub metrics: Arc<MetricCatalog>,
    pub(crate) system_database: Option<DatabaseConfig>,
    pub databases: BTreeMap<String, DatabaseConfig>,
    pub(crate) memories: Arc<BTreeMap<String, memory::Declaration>>,
    pub(crate) embedding_model: Option<String>,
    pub models: BTreeMap<String, ModelConfig>,
    pub volumes: BTreeMap<String, FsVolume>,
    pub signal_processors: BTreeMap<String, SignalProcessorConfig>,
    pub signal_devices: BTreeMap<String, SignalDeviceConfig>,
    pub audio_inputs: BTreeMap<String, AudioConfig>,
    pub audio_outputs: BTreeMap<String, AudioConfig>,
    pub(crate) signal_graphs: BTreeMap<String, ::signal::graph::GraphConfig>,
    pub module_dir: PathBuf,
    pub modules: BTreeMap<String, Arc<Module>>,
    pub groups: BTreeMap<String, InstanceGroup>,
    pub(crate) instance_hooks: BTreeMap<String, Vec<crate::executor::hooks::Hook>>,
    pub channels: BTreeMap<String, ChannelConfig>,
    pub(crate) pipes: BTreeMap<String, Vec<String>>,
}

impl ConfigFile {
    pub fn resolve(self, config_dir: &Path) -> Result<Config> {
        for (name, value) in &self.other {
            let entries = value
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_else(|| std::slice::from_ref(value));
            ensure!(
                !entries.iter().any(|entry| entry.get("metrics").is_some()),
                "unknown section {name}.metrics"
            );
        }
        let mut metrics = MetricCatalog::new(self.system.metrics, self.metrics)?;
        let module_dir = config_dir.join(self.runtime.module_dir);
        let mut modules = BTreeMap::new();
        for declaration in self.module {
            let mut module = declaration.module;
            module.js = crate::module::JsOptions::default().narrow(module.js)?;
            metrics.bind(Entity::Module, &module.name, declaration.metrics)?;
            ensure!(
                !module.entrypoint.as_os_str().is_empty(),
                "module '{}' has an empty entrypoint",
                module.name
            );
            ensure!(
                !modules.contains_key(&module.name),
                "duplicate module '{}'",
                module.name
            );
            module.entrypoint = module_dir.join(module.entrypoint);
            modules.insert(module.name.clone(), Arc::new(module));
        }

        let mut instance_tools = BTreeMap::new();
        let mut groups = BTreeMap::new();
        let mut instance_hooks = BTreeMap::new();
        let mut assignments = Vec::new();
        for group in self.instance {
            assignments.push((group.id.clone(), group.roles, group.access));
            let id = group.id;
            metrics.bind(Entity::Instance, &id, group.metrics)?;
            ensure!(!groups.contains_key(&id), "duplicate instance group '{id}'");
            let Some(module) = modules.get(&group.module) else {
                bail!(
                    "instance group '{id}' references unknown module '{}'",
                    group.module
                );
            };
            let mut schedulers = group.scheduler.into_iter();
            let SchedulerConfig { scale, restart } = schedulers.next().unwrap_or_default();
            ensure!(
                schedulers.next().is_none(),
                "multiple scheduler entries for instance group '{id}'"
            );
            ensure!(
                scale.min <= scale.max,
                "min exceeds max for instance group '{id}'"
            );

            let mut vars = toml::Table::new();
            for (key, value) in group.vars.into_iter().flatten() {
                ensure!(
                    !vars.contains_key(&key),
                    "duplicate variable '{key}' for instance group '{id}'"
                );
                vars.insert(key, value);
            }
            let js = module.js.narrow(group.js)?;
            if !group.tools.is_empty() {
                ensure!(
                    js.enabled(crate::module::Capability::Tool),
                    "group '{id}' requires tool capability"
                );
                instance_tools.insert(id.clone(), group.tools);
            }
            let hooks = group.hooks.resolve(&modules)?;
            if !hooks.is_empty() {
                instance_hooks.insert(id.clone(), hooks);
            }
            groups.insert(
                id.clone(),
                InstanceGroup {
                    id,
                    module: Arc::clone(module),
                    js,
                    vars,
                    scale,
                    restart,
                },
            );
        }
        let http_clients = http::clients(self.http_clients)?;
        let tools = crate::tools::resolve(self.tool, &modules, &groups, &http_clients, config_dir)?;
        let instance_tools = instance_tools
            .into_iter()
            .map(|(group, ids)| {
                crate::tools::validate_names(
                    &ids,
                    |id| tools.contains_key(id),
                    &format!("group '{group}'"),
                )?;
                Ok((group, Arc::new(ids.into_iter().collect())))
            })
            .collect::<Result<BTreeMap<_, _>>>()?;
        let mut channels = BTreeMap::new();
        let mut declared = BTreeMap::new();
        for channel in self.channel {
            let id = channel.id;
            metrics.bind(Entity::Channel, &id, channel.metrics)?;
            let buffer = match channel.policy {
                Policy::Block => Buffer::Block(channel.capacity),
                Policy::Drop => Buffer::DropOldest(channel.capacity.try_into().map_err(|_| {
                    anyhow::anyhow!("channel '{id}': drop requires positive capacity")
                })?),
            };
            ensure!(!channels.contains_key(&id), "duplicate channel '{id}'");
            if let Some(kind) = channel.kind {
                declared.insert(id.clone(), kind);
            }
            channels.insert(
                id,
                ChannelConfig {
                    kind: ChannelType::Message,
                    buffer,
                    publish: channel.publish,
                },
            );
        }
        let mut volumes = BTreeMap::new();
        for volume in self.volume {
            metrics.bind(Entity::Volume, &volume.id, volume.metrics)?;
            ensure!(
                volume.backend.as_deref().unwrap_or("fs") == "fs",
                "volume '{}': only the fs backend is supported",
                volume.id
            );
            ensure!(
                !volume.id.is_empty() && !volume.path.as_os_str().is_empty(),
                "volume id and path must be nonempty"
            );
            ensure!(
                !volumes.contains_key(&volume.id),
                "duplicate volume '{}'",
                volume.id
            );
            volumes.insert(
                volume.id,
                FsVolume {
                    path: config_dir.join(volume.path),
                    read_only: volume.read_only,
                },
            );
        }
        let mut signal_processors = BTreeMap::new();
        for processor in self.signal_processors {
            let id = processor.id;
            ensure!(
                !id.trim().is_empty(),
                "signal-processor id must be nonempty"
            );
            ensure!(
                !processor.path.trim().is_empty(),
                "signal-processor '{id}': path must be nonempty"
            );
            ensure!(
                !signal_processors.contains_key(&id),
                "duplicate signal-processor '{id}'"
            );
            signal_processors.insert(
                id,
                SignalProcessorConfig {
                    path: config_dir.join(processor.path),
                    params: processor.params,
                },
            );
        }
        let pipes = pipe::resolve(self.pipe, &channels)?;
        let signal_devices = signal::devices(self.signal_devices)?;
        let audio_inputs = signal::audio(self.audio_inputs, "audio-input")?;
        let audio_outputs = signal::audio(self.audio_outputs, "audio-output")?;
        let signal_graphs = signal::graphs(
            self.signal_graphs,
            &signal_devices,
            &signal_processors,
            &audio_inputs,
            &audio_outputs,
            &channels,
            &pipes,
        )?;
        pipe::resolve_types(&mut channels, &declared, &pipes, &signal_graphs)?;
        let system_database = self
            .runtime
            .database
            .map(database::system)
            .transpose()
            .map_err(|error| anyhow::anyhow!("runtime.database: {error}"))?;
        let databases = database::resolve(self.database, config_dir, &mut metrics)?;
        let models = model::resolve(self.model, config_dir, &http_clients, &mut metrics)?;
        if let Some(id) = &self.runtime.embedding_model {
            ensure!(
                matches!(models.get(id), Some(ModelConfig::OpenAiEmbeddings(_))),
                "runtime.embedding_model requires an openai-embeddings model, got '{id}'"
            );
        }
        let memories = memory::resolve(self.memory, &models, system_database.is_some())?;
        let mut agent_assignments = Vec::new();
        let mut agents = agent::resolve(
            self.agent,
            &models,
            &http_clients,
            &tools,
            &modules,
            &volumes,
            &databases,
            self.runtime.artifact_volume,
            &mut agent_assignments,
        )?;
        let access = access::AccessManager::resolve(
            self.access,
            self.role,
            self.principal,
            assignments,
            agent_assignments,
            |kind, id| match kind {
                "agent" => agents.contains_key(id),
                "volume" => volumes.contains_key(id),
                "tool" => crate::tools::builtin(id).is_some() || tools.contains_key(id),
                "model" => models.contains_key(id),
                "memory" => memories.contains_key(id),
                "channel" => channels.contains_key(id),
                "database" => databases.contains_key(id),
                "metric" => metrics.get(id).is_some(),
                "http-client" => http_clients.contains_key(id),
                _ => false,
            },
        )?;
        for (id, agent) in &agents {
            if let Some(remote) = &agent.a2a {
                if let Some(client) = &remote.http_client {
                    ensure!(
                        access.agent(id).permitted("http-client", client, "request"),
                        "agent '{id}' lacks request permission for http-client '{client}'"
                    );
                }
                continue;
            }
            if !agent.memory.is_empty() {
                memory::validate(id, &agent.memory, &memories, &access.agent(id))?;
            }
            ensure!(
                access.agent(id).permitted("model", &agent.model, "run"),
                "agent '{id}' lacks run permission for model '{}'",
                agent.model
            );
        }
        let http_servers = http::servers(
            self.http_servers,
            &modules,
            &volumes,
            &mut agents,
            &access,
            self.mcp,
            &tools,
        )?;
        Ok(Config {
            instance_threads: self.runtime.instance_threads,
            max_temporary_agents: self.runtime.max_temporary_agents.unwrap_or(32),
            agents,
            tools: Arc::new(tools),
            instance_tools,
            access: Arc::new(access),
            config_dir: config_dir.into(),
            signal_devices,
            audio_inputs,
            audio_outputs,
            signal_graphs,
            signal_processors,
            http_servers,
            http_clients,
            databases,
            system_database,
            embedding_model: self.runtime.embedding_model,
            memories: Arc::new(memories),
            models,
            metrics: Arc::new(metrics),
            volumes,
            module_dir,
            modules,
            groups,
            instance_hooks,
            pipes,
            channels,
        })
    }
}
