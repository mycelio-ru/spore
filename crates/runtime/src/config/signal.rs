use super::{ChannelConfig, SignalProcessorConfig};
use ::signal::graph::{AudioConfig, Endpoint, GraphConfig, SignalDeviceConfig};
use anyhow::{Context, Result, ensure};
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
        ensure!(!id.trim().is_empty(), "{kind} id must be nonempty");
        ensure!(
            result.insert(id.clone(), value).is_none(),
            "duplicate {kind} '{id}'"
        );
    }
    Ok(result)
}
pub(super) fn devices(
    values: Vec<SignalDeviceConfig>,
) -> Result<BTreeMap<String, SignalDeviceConfig>> {
    index(values, "signal-device", |v| {
        ensure!(
            !v.backend.trim().is_empty(),
            "signal-device '{}': empty backend",
            v.id
        );
        Ok(&v.id)
    })
}
pub(super) fn audio(values: Vec<AudioConfig>, kind: &str) -> Result<BTreeMap<String, AudioConfig>> {
    index(values, kind, |v| {
        ensure!(
            !v.device.trim().is_empty() && v.sample_rate_hz != Some(0) && v.channels != Some(0),
            "{kind} '{}': expected nonempty device and positive PCM rate and channels",
            v.id
        );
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
        ensure!(
            !graph.id.trim().is_empty() && !graph.ports.is_empty(),
            "signal-graph '{}': expected id and ports",
            graph.id
        );
        for (name, channel) in graph.ports {
            let at = || {
                format!(
                    "signal-graph '{}' binding '{name}' to '{channel}'",
                    graph.id
                )
            };
            let (kind, rest) = name.split_once('.').with_context(at)?;
            ensure!(
                matches!(
                    kind,
                    "signal-processor" | "signal-device" | "audio-input" | "audio-output"
                ),
                "{}: unknown resource type '{kind}'",
                at()
            );
            let (id, port) = rest
                .rmatch_indices('.')
                .map(|(i, _)| (&rest[..i], &rest[i + 1..]))
                .find(|(id, _)| match kind {
                    "signal-processor" => processors.contains_key(*id),
                    "signal-device" => devices.contains_key(*id),
                    "audio-input" => inputs.contains_key(*id),
                    _ => outputs.contains_key(*id),
                })
                .with_context(|| format!("{}: unknown resource or port", at()))?;
            let valid = match kind {
                "signal-device" => matches!(port, "iq_in" | "iq_out"),
                "audio-input" => port == "pcm_out",
                "audio-output" => port == "pcm_in",
                _ => !port.is_empty(),
            };
            ensure!(valid, "{}: unknown port '{port}'", at());
            ensure!(channels.contains_key(&channel), "{}: unknown channel", at());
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
        ensure!(
            result
                .insert(
                    graph.id.clone(),
                    GraphConfig {
                        ports,
                        channels: connected
                    }
                )
                .is_none(),
            "duplicate signal-graph '{}'",
            graph.id
        );
    }
    Ok(result)
}
