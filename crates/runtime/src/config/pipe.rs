use super::ChannelConfig;
use anyhow::{Result, ensure};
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
        ensure!(channels.contains_key(&src), "pipe: unknown source '{src}'");
        ensure!(!routes.contains_key(&src), "duplicate pipe source '{src}'");
        ensure!(!dst.is_empty(), "pipe '{src}': empty dst");
        let mut seen = BTreeSet::new();
        for id in &dst {
            ensure!(
                channels.contains_key(id),
                "pipe '{src}': unknown destination '{id}'"
            );
            ensure!(
                seen.insert(id),
                "pipe '{src}': duplicate destination '{id}'"
            );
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
    ensure!(
        incoming.is_empty(),
        "cycle in pipe graph; unresolved channels: {:?}",
        incoming.keys()
    );
    Ok(routes)
}

/// Only type constraints travel upstream. Delivery always follows src -> dst.
pub(super) fn resolve_types(
    channels: &mut BTreeMap<String, ChannelConfig>,
    declared: &BTreeMap<String, super::ChannelType>,
    pipes: &BTreeMap<String, Vec<String>>,
    graphs: &BTreeMap<String, signal::graph::GraphConfig>,
) -> Result<()> {
    use super::ChannelType;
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
                    ensure!(
                        kind == expected,
                        "pipe connects channel '{other}' ({}) to '{id}' ({})",
                        expected.as_str(),
                        kind.as_str()
                    );
                }
                constraint = Some((id, kind));
            }
        }
        let kind = match (constraint, binding) {
            (Some((id, kind)), Some(port)) if kind != ChannelType::Signal => {
                anyhow::bail!(
                    "channel '{id}' ({}) conflicts with signal channel '{}' bound to {}",
                    kind.as_str(),
                    port.channel,
                    port.name()
                )
            }
            (_, Some(_)) => ChannelType::Signal,
            (Some((id, ChannelType::Signal)), None) => {
                anyhow::bail!("channel '{id}' (signal) requires a signal-graph port")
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
