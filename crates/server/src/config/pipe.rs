use super::{ChannelConfig, ChannelType};
use crate::errors::{Error, Result};
use channel::Buffer;
use runtime::metrics::{Binding, Entity, MetricCatalog};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Declaration {
    src: String,
    dst: Vec<String>,
}

pub(super) fn resolve(
    declarations: Vec<Declaration>,
    channels: &BTreeMap<String, ChannelConfig>,
) -> Result<BTreeMap<String, Vec<String>>> {
    let mut routes = BTreeMap::new();
    for Declaration { src, dst } in declarations {
        if !channels.contains_key(&src) {
            return Err(Error::PipeSource(format!("pipe: unknown source '{src}'")));
        }
        if routes.contains_key(&src) {
            return Err(Error::DuplicateSource(format!(
                "duplicate pipe source '{src}'"
            )));
        }
        if dst.is_empty() {
            return Err(Error::EmptyDestination(format!("pipe '{src}': empty dst")));
        }
        let mut seen = BTreeSet::new();
        for id in &dst {
            if !channels.contains_key(id) {
                return Err(Error::Destination(format!(
                    "pipe '{src}': unknown destination '{id}'"
                )));
            }
            if !seen.insert(id) {
                return Err(Error::DuplicateDestination(format!(
                    "pipe '{src}': duplicate destination '{id}'"
                )));
            }
        }
        routes.insert(src, dst);
    }

    // Remove nodes with no remaining upstream pipe. A cycle cannot be removed.
    let mut incoming = BTreeMap::<&String, usize>::new();
    for (src, dst) in &routes {
        incoming.entry(src).or_default();
        for id in dst {
            *incoming.entry(id).or_default() += 1;
        }
    }
    let mut ready: Vec<_> = incoming
        .iter()
        .filter_map(|(&id, &n)| (n == 0).then_some(id))
        .collect();
    while let Some(src) = ready.pop() {
        incoming.remove(src);
        if let Some(dst) = routes.get(src) {
            for id in dst {
                let n = incoming.get_mut(id).unwrap();
                *n -= 1;
                if *n == 0 {
                    ready.push(id);
                }
            }
        }
    }
    if !incoming.is_empty() {
        return Err(Error::PipeCycle(format!(
            "cycle in pipe graph; unresolved channels: {:?}",
            incoming.keys()
        )));
    };
    Ok(routes)
}

/// Only type constraints travel upstream. Delivery always follows src -> dst.
pub(super) fn resolve_types(
    channels: &mut BTreeMap<String, ChannelConfig>,
    declared: &BTreeMap<String, super::ChannelType>,
    pipes: &BTreeMap<String, Vec<String>>,
    graphs: &BTreeMap<String, signal::graph::GraphConfig>,
) -> Result<()> {
    let mut links = BTreeMap::<&str, Vec<&str>>::new();
    for (src, targets) in pipes {
        for dst in targets {
            links.entry(src).or_default().push(dst);
            links.entry(dst).or_default().push(src);
        }
    }
    let mut ports = BTreeMap::new();
    for graph in graphs.values() {
        for port in &graph.ports {
            ports.insert(port.channel.as_str(), port);
        }
    }
    let mut remaining = channels.keys().cloned().collect::<BTreeSet<_>>();
    while let Some(start) = remaining.pop_first() {
        let mut group = BTreeSet::new();
        let mut stack = vec![start.as_str()];
        while let Some(id) = stack.pop() {
            if !group.insert(id) {
                continue;
            }
            if let Some(neighbors) = links.get(id) {
                stack.extend(neighbors);
            }
        }
        let mut constraint: Option<(&str, ChannelType)> = None;
        let mut binding = None;
        for &id in &group {
            remaining.remove(id);
            if let Some(port) = ports.get(id) {
                binding = Some(*port);
            }
            if let Some(&kind) = declared.get(id) {
                if let Some((other, expected)) = constraint {
                    if kind != expected {
                        return Err(Error::ChannelType(format!(
                            "pipe connects channel '{other}' ({}) to '{id}' ({})",
                            expected.as_str(),
                            kind.as_str()
                        )));
                    }
                }
                constraint = Some((id, kind));
            }
        }
        let kind = match (constraint, binding) {
            (Some((id, kind)), Some(port)) if kind != ChannelType::Signal => {
                return Err(Error::SignalConflict(format!(
                    "channel '{id}' ({}) conflicts with signal channel '{}' bound to {}",
                    kind.as_str(),
                    port.channel,
                    port.name()
                )));
            }
            (_, Some(_)) => ChannelType::Signal,
            (Some((id, ChannelType::Signal)), None) => {
                return Err(Error::PortRequired(format!(
                    "channel '{id}' (signal) requires a signal-graph port"
                )));
            }
            (Some((_, kind)), None) => kind,
            (None, None) => ChannelType::Message,
        };
        for id in group {
            channels.get_mut(id).unwrap().kind = kind;
        }
    }
    Ok(())
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Policy {
    #[default]
    Block,
    Drop,
}

#[derive(Deserialize)]
pub(super) struct ChannelDeclaration {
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

pub(super) fn channels(
    declarations: Vec<ChannelDeclaration>,
    metrics: &mut MetricCatalog,
) -> Result<(
    BTreeMap<String, ChannelConfig>,
    BTreeMap<String, ChannelType>,
)> {
    let mut channels = BTreeMap::new();
    let mut declared = BTreeMap::new();
    for channel in declarations {
        let id = channel.id;
        metrics.bind(Entity::Channel, &id, channel.metrics)?;
        let buffer = match channel.policy {
            Policy::Block => Buffer::Block(channel.capacity),
            Policy::Drop => Buffer::DropOldest(channel.capacity.try_into().map_err(|_| {
                Error::DropCapacity(format!("channel '{id}': drop requires positive capacity"))
            })?),
        };
        if channels.contains_key(&id) {
            return Err(Error::ChannelDuplicate(format!("duplicate channel '{id}'")));
        }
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
    Ok((channels, declared))
}
