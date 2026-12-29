use super::{ChannelConfig, SignalProcessorConfig};
use crate::errors::{Error, Result};
use ::signal::graph::{AudioConfig, Endpoint, GraphConfig, SignalDeviceConfig};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Declaration {
    id: String,
    ports: BTreeMap<String, String>,
}

fn index<T>(
    values: Vec<T>,
    kind: &str,
    validate: impl Fn(&T) -> Result<&str>,
) -> Result<BTreeMap<String, T>> {
    let mut result = BTreeMap::new();
    for value in values {
        let id = validate(&value)?.to_owned();
        if id.trim().is_empty() {
            return Err(Error::SignalId(format!("{kind} id must be nonempty")));
        }
        if result.insert(id.clone(), value).is_some() {
            return Err(Error::SignalDuplicate(format!("duplicate {kind} '{id}'")));
        }
    }
    Ok(result)
}
pub(super) fn devices(
    values: Vec<SignalDeviceConfig>,
) -> Result<BTreeMap<String, SignalDeviceConfig>> {
    index(values, "signal-device", |v| {
        if v.backend.trim().is_empty() {
            return Err(Error::Backend(format!(
                "signal-device '{}': empty backend",
                v.id
            )));
        }
        Ok(&v.id)
    })
}
pub(super) fn audio(values: Vec<AudioConfig>, kind: &str) -> Result<BTreeMap<String, AudioConfig>> {
    index(values, kind, |v| {
        if !(!v.device.trim().is_empty() && v.sample_rate_hz != Some(0) && v.channels != Some(0)) {
            return Err(Error::Pcm(format!(
                "{kind} '{}': expected nonempty device and positive PCM rate and channels",
                v.id
            )));
        }
        Ok(&v.id)
    })
}

pub(super) fn graphs(
    declarations: Vec<Declaration>,
    devices: &BTreeMap<String, SignalDeviceConfig>,
    processors: &BTreeMap<String, SignalProcessorConfig>,
    inputs: &BTreeMap<String, AudioConfig>,
    outputs: &BTreeMap<String, AudioConfig>,
    channels: &BTreeMap<String, ChannelConfig>,
    pipes: &BTreeMap<String, Vec<String>>,
) -> Result<BTreeMap<String, GraphConfig>> {
    let mut result = BTreeMap::new();
    for graph in declarations {
        let mut ports = Vec::new();
        let mut connected = BTreeSet::new();
        if !(!graph.id.trim().is_empty() && !graph.ports.is_empty()) {
            return Err(Error::Ports(format!(
                "signal-graph '{}': expected id and ports",
                graph.id
            )));
        }
        for (name, channel) in graph.ports {
            let at = || {
                format!(
                    "signal-graph '{}' binding '{name}' to '{channel}'",
                    graph.id
                )
            };
            let (kind, rest) = name
                .split_once('.')
                .ok_or_else(|| Error::SignalPort(at()))?;
            if !(matches!(
                kind,
                "signal-processor" | "signal-device" | "audio-input" | "audio-output"
            )) {
                return Err(Error::ResourceKind(format!(
                    "{}: unknown resource type '{kind}'",
                    at()
                )));
            };
            let (id, port) = rest
                .rmatch_indices('.')
                .map(|(i, _)| (&rest[..i], &rest[i + 1..]))
                .find(|(id, _)| match kind {
                    "signal-processor" => processors.contains_key(*id),
                    "signal-device" => devices.contains_key(*id),
                    "audio-input" => inputs.contains_key(*id),
                    _ => outputs.contains_key(*id),
                })
                .ok_or_else(|| {
                    Error::UnknownResource(format!("{}: unknown resource or port", at()))
                })?;
            let valid = match kind {
                "signal-device" => matches!(port, "iq_in" | "iq_out"),
                "audio-input" => port == "pcm_out",
                "audio-output" => port == "pcm_in",
                _ => !port.is_empty(),
            };
            if !valid {
                return Err(Error::Port(format!("{}: unknown port '{port}'", at())));
            }
            if !channels.contains_key(&channel) {
                return Err(Error::UnknownChannel(format!("{}: unknown channel", at())));
            }
            connected.insert(channel.clone());
            ports.push(Endpoint {
                kind: kind.into(),
                id: id.into(),
                port: port.into(),
                channel,
            });
        }
        // Pipe branches inherit the generation, including published leaves with no native consumer.
        loop {
            let before = connected.len();
            for (src, dst) in pipes {
                if connected.contains(src) || dst.iter().any(|d| connected.contains(d)) {
                    connected.insert(src.clone());
                    connected.extend(dst.iter().cloned());
                }
            }
            if connected.len() == before {
                break;
            }
        }
        if !(result
            .insert(
                graph.id.clone(),
                GraphConfig {
                    ports,
                    channels: connected,
                },
            )
            .is_none())
        {
            return Err(Error::GraphDuplicate(format!(
                "duplicate signal-graph '{}'",
                graph.id
            )));
        };
    }
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProcessorDeclaration {
    id: String,
    path: String,
    #[serde(default)]
    params: toml::Table,
}

pub(super) fn processors(
    declarations: Vec<ProcessorDeclaration>,
    config_dir: &std::path::Path,
) -> Result<BTreeMap<String, SignalProcessorConfig>> {
    let mut signal_processors = BTreeMap::new();
    for processor in declarations {
        let id = processor.id;
        if id.trim().is_empty() {
            return Err(Error::ProcessorId);
        }
        if processor.path.trim().is_empty() {
            return Err(Error::ProcessorPath(format!(
                "signal-processor '{id}': path must be nonempty"
            )));
        }
        if signal_processors.contains_key(&id) {
            return Err(Error::ProcessorDuplicate(format!(
                "duplicate signal-processor '{id}'"
            )));
        }
        signal_processors.insert(
            id,
            SignalProcessorConfig {
                path: config_dir.join(processor.path),
                params: processor.params,
            },
        );
    }
    Ok(signal_processors)
}
