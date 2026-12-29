use crate::{ChannelConfig, http, instance::InstanceGroup, metrics::MetricCatalog, module::Module};
use agent::registry::Settings as AgentConfig;
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

pub struct Settings {
    pub instance_threads: Option<std::num::NonZeroU32>,
    pub agents: BTreeMap<String, AgentConfig>,
    pub tools: Arc<crate::tools::Registry>,
    pub instance_tools: BTreeMap<String, Arc<std::collections::BTreeSet<String>>>,
    pub access: Arc<access::AccessManager>,
    pub http_servers: Vec<Arc<http::HttpServer>>,
    pub metrics: Arc<MetricCatalog>,
    pub module_dir: PathBuf,
    pub modules: BTreeMap<String, Arc<Module>>,
    pub groups: BTreeMap<String, InstanceGroup>,
    pub handlers: Arc<crate::Handlers>,
    pub instance_hooks: BTreeMap<String, Vec<agent::hooks::Hook>>,
    pub channels: BTreeMap<String, ChannelConfig>,
    pub pipes: BTreeMap<String, Vec<String>>,
}
