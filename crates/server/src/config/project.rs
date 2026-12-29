mod agent;
mod database;
pub(super) mod hooks;
pub mod http;
mod instance;
mod model;
mod pipe;
mod signal;
mod tool;
mod values;
mod volume;

pub use ::signal::graph::{AudioConfig, SignalDeviceConfig};
pub use ::signal::processor::SignalProcessorConfig;
pub use agent::AgentConfig;
pub use database::DatabaseConfig;
pub use model::ModelConfig;
pub use runtime::{ChannelConfig, ChannelType, Settings};
pub use volume::FsVolume;

use crate::errors::{Error, Result};
use ::agent::memory::config as memory;
use runtime::metrics::{MetricCatalog, SystemConfig};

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

#[derive(Default, Deserialize)]
#[serde(default)]
struct Declarations {
    access: access::Settings,
    agent: Vec<agent::Declaration>,
    role: Vec<access::Role>,
    principal: Vec<access::Principal>,
    runtime: RuntimeSettings,
    module: Vec<instance::ModuleDeclaration>,
    system: SystemConfig,
    metrics: Option<toml::Value>,
    #[serde(flatten)]
    other: toml::Table,
    instance: Vec<instance::GroupConfig>,
    channel: Vec<pipe::ChannelDeclaration>,
    #[serde(rename = "signal-processor")]
    signal_processors: Vec<signal::ProcessorDeclaration>,
    #[serde(rename = "signal-device")]
    signal_devices: Vec<SignalDeviceConfig>,
    #[serde(rename = "audio-input")]
    audio_inputs: Vec<AudioConfig>,
    #[serde(rename = "audio-output")]
    audio_outputs: Vec<AudioConfig>,
    #[serde(rename = "signal-graph")]
    signal_graphs: Vec<signal::Declaration>,
    pipe: Vec<pipe::Declaration>,
    volume: Vec<volume::Declaration>,
    memory: Vec<memory::Declaration>,
    model: Vec<model::ModelDeclaration>,
    tool: Vec<tool::Declaration>,
    mcp: Vec<http::Mcp>,
    database: Option<toml::Value>,
    #[serde(rename = "http-server")]
    http_servers: Vec<toml::Table>,
    #[serde(rename = "http-client")]
    http_clients: Vec<toml::Table>,
}

pub struct Project {
    pub settings: Settings,
    pub resources: ResourceSettings,
}

pub struct ResourceSettings {
    pub max_temporary_agents: usize,
    pub config_dir: PathBuf,
    pub http_clients: BTreeMap<String, http::HttpClient>,
    pub system_database: Option<DatabaseConfig>,
    pub databases: BTreeMap<String, DatabaseConfig>,
    pub memories: Arc<BTreeMap<String, memory::Declaration>>,
    pub embedding_model: Option<String>,
    pub models: BTreeMap<String, ModelConfig>,
    pub volumes: BTreeMap<String, FsVolume>,
    pub signal_processors: BTreeMap<String, SignalProcessorConfig>,
    pub signal_devices: BTreeMap<String, SignalDeviceConfig>,
    pub audio_inputs: BTreeMap<String, AudioConfig>,
    pub audio_outputs: BTreeMap<String, AudioConfig>,
    pub signal_graphs: BTreeMap<String, ::signal::graph::GraphConfig>,
}

#[derive(Default)]
pub struct ConfigFile {
    declarations: Declarations,
    secrets: Vec<String>,
}

impl<'de> Deserialize<'de> for ConfigFile {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let table = toml::Table::deserialize(deserializer)?;
        Self::from_table(table, |name| std::env::var(name).ok())
            .map(|(project, _)| project)
            .map_err(|error| serde::de::Error::custom(format!("{error:#}")))
    }
}

fn protected(error: Error, secrets: &[String]) -> Error {
    if secrets.is_empty() {
        return error;
    }
    let mut message = format!("{error:#}");
    for value in secrets {
        message = message.replace(value, "[redacted]");
    }
    Error::Redacted(message)
}

impl ConfigFile {
    pub(super) fn from_table(
        mut table: toml::Table,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<(Self, Option<toml::Value>)> {
        let secrets = values::prepare(&mut table, &lookup)?;
        let logging = table.remove("logging");
        let declarations = table
            .try_into()
            .map_err(|e: toml::de::Error| protected(e.into(), &secrets))?;
        Ok((
            Self {
                declarations,
                secrets,
            },
            logging,
        ))
    }

    pub fn resolve(self, config_dir: &Path) -> Result<Project> {
        self.declarations
            .resolve(config_dir)
            .map_err(|e| protected(e, &self.secrets))
    }
}

impl Declarations {
    fn resolve(self, config_dir: &Path) -> Result<Project> {
        for (name, value) in &self.other {
            let entries = value
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_else(|| std::slice::from_ref(value));
            if entries.iter().any(|entry| entry.get("metrics").is_some()) {
                return Err(Error::SectionMetrics(format!(
                    "unknown section {name}.metrics"
                )));
            }
        }
        let mut metrics = MetricCatalog::new(self.system.metrics, self.metrics)?;
        let module_dir = config_dir.join(self.runtime.module_dir);
        let modules = instance::modules(self.module, &module_dir, &mut metrics)?;
        let http_clients = http::clients(self.http_clients)?;
        let (mut channels, declared) = pipe::channels(self.channel, &mut metrics)?;
        let volumes = volume::resolve(self.volume, config_dir, &mut metrics)?;
        let signal_processors = signal::processors(self.signal_processors, config_dir)?;
        let signal_devices = signal::devices(self.signal_devices)?;
        let audio_inputs = signal::audio(self.audio_inputs, "audio-input")?;
        let audio_outputs = signal::audio(self.audio_outputs, "audio-output")?;
        let system_database = self
            .runtime
            .database
            .map(database::system)
            .transpose()
            .map_err(|error| Error::RuntimeDatabase(format!("runtime.database: {error}")))?;
        let databases = database::resolve(self.database, config_dir, &mut metrics)?;

        // Resolve references only after collecting the resources they can target.
        let mut handlers = Default::default();
        let instance::Groups {
            groups,
            instance_hooks,
            instance_tools,
            assignments,
        } = instance::groups(self.instance, &modules, &mut handlers, &mut metrics)?;
        let tools = tool::resolve(
            self.tool,
            &modules,
            &mut handlers,
            &groups,
            &http_clients,
            config_dir,
        )?;
        let instance_tools = instance_tools
            .into_iter()
            .map(|(group, ids)| {
                ::agent::tools::validate_names(
                    &ids,
                    |id| tools.contains_key(id),
                    &format!("group '{group}'"),
                )?;
                Ok((group, Arc::new(ids.into_iter().collect())))
            })
            .collect::<Result<BTreeMap<_, _>>>()?;
        let pipes = pipe::resolve(self.pipe, &channels)?;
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
        let models = model::resolve(self.model, config_dir, &http_clients, &mut metrics)?;
        if let Some(id) = &self.runtime.embedding_model {
            if !matches!(models.get(id), Some(ModelConfig::OpenAiEmbeddings(_))) {
                return Err(Error::Embedding(format!(
                    "runtime.embedding_model requires an openai-embeddings model, got '{id}'"
                )));
            }
        }
        let memories = memory::resolve(
            self.memory,
            |id| matches!(models.get(id), Some(ModelConfig::OpenAiChat(_))),
            system_database.is_some(),
        )?;
        let mut agent_assignments = Vec::new();
        let (agents, exposures) = agent::resolve(
            self.agent,
            &models,
            &http_clients,
            &tools,
            &modules,
            &mut handlers,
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
                "tool" => ::agent::tools::builtin(id).is_some() || tools.contains_key(id),
                "model" => models.contains_key(id),
                "memory" => memories.contains_key(id),
                "channel" => channels.contains_key(id),
                "database" => databases.contains_key(id),
                "metric" => metrics.get(id).is_some(),
                "http-client" => http_clients.contains_key(id),
                _ => false,
            },
        )?;
        agent::validate_access(&agents, &memories, &access)?;
        let http_servers = http::servers(
            self.http_servers,
            &modules,
            &volumes,
            &agents,
            exposures,
            &access,
            self.mcp,
            &tools,
        )?;
        Ok(Project {
            settings: Settings {
                instance_threads: self.runtime.instance_threads,
                agents,
                tools: Arc::new(tools),
                instance_tools,
                access: Arc::new(access),
                http_servers,
                metrics: Arc::new(metrics),
                module_dir,
                modules,
                groups,
                instance_hooks,
                handlers: Arc::new(handlers),
                pipes,
                channels,
            },
            resources: ResourceSettings {
                max_temporary_agents: self.runtime.max_temporary_agents.unwrap_or(32),
                config_dir: config_dir.into(),
                signal_devices,
                audio_inputs,
                audio_outputs,
                signal_graphs,
                signal_processors,
                http_clients,
                databases,
                system_database,
                embedding_model: self.runtime.embedding_model,
                memories: Arc::new(memories),
                models,
                volumes,
            },
        })
    }
}
