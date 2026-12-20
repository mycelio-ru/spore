use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// Validated resources and routes borrowed only while preparing the graph service.
pub struct Config<'a> {
    pub config_dir: &'a Path,
    pub signal_devices: &'a BTreeMap<String, SignalDeviceConfig>,
    pub audio_inputs: &'a BTreeMap<String, AudioConfig>,
    pub audio_outputs: &'a BTreeMap<String, AudioConfig>,
    pub signal_graphs: &'a BTreeMap<String, GraphConfig>,
    pub pipes: &'a BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignalDeviceConfig {
    pub id: String,
    pub backend: String,
    #[serde(default)]
    pub options: toml::Table,
}

#[derive(Clone, Copy, Deserialize)]
pub enum PcmFormat {
    F32,
    S16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioConfig {
    pub id: String,
    #[serde(default = "default_device")]
    pub device: String,
    pub format: Option<PcmFormat>,
    pub sample_rate_hz: Option<u32>,
    pub channels: Option<u32>,
}
fn default_device() -> String {
    "default".into()
}

#[derive(Clone)]
pub struct Endpoint {
    pub kind: String,
    pub id: String,
    pub port: String,
    pub channel: String,
}
impl Endpoint {
    pub fn resource(&self) -> String {
        format!("{} '{}'", self.kind, self.id)
    }
    pub fn name(&self) -> String {
        format!("{}.{}.{}", self.kind, self.id, self.port)
    }
}

pub struct GraphConfig {
    pub ports: Vec<Endpoint>,
    pub channels: BTreeSet<String>,
}
