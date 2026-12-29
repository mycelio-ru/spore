use super::{Config, Endpoint, GraphConfig, PcmFormat, Slots};
use super::{device::Backend, resource::Resource};
use crate::Result;
use signal_processor_abi::*;
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Flow {
    pub source: Endpoint,
    pub pool_count: usize,
    pub sinks: Vec<Endpoint>,
    pub channels: Vec<String>,
    modes: Vec<(String, Vec<SporeMode>)>,
}

pub(super) fn describe(m: &SporeMode) -> String {
    let format = match m.format {
        SPORE_FMT_CS8 => "CS8".into(),
        SPORE_FMT_CU8 => "CU8".into(),
        SPORE_FMT_CS16 => "CS16".into(),
        SPORE_FMT_CF32 => "CF32".into(),
        SPORE_FMT_F32 => "F32".into(),
        SPORE_FMT_S16 => "S16".into(),
        other => format!("format {other}"),
    };
    let rate = if m.sample_rate_hz == 0. {
        "any".into()
    } else {
        m.sample_rate_hz.to_string()
    };
    let channels = if m.channels == 0 {
        "any".into()
    } else {
        m.channels.to_string()
    };
    let layout = match m.layout {
        SPORE_LAYOUT_INTERLEAVED => "interleaved".into(),
        other => format!("layout {other}"),
    };
    let scale = match m.scale {
        SPORE_SCALE_ANY => "any scale".into(),
        SPORE_SCALE_KNOWN => "known scale".into(),
        SPORE_SCALE_EXACT => format!("zero {}, full scale {}", m.zero_code, m.full_scale),
        other => format!("scale {other}"),
    };
    format!("{format} {rate} Hz, {channels} ch, {layout}, {scale}")
}

fn intersect(mut a: SporeMode, b: &SporeMode) -> Option<SporeMode> {
    if a.format != b.format
        || a.layout != b.layout
        || a.channels != 0 && b.channels != 0 && a.channels != b.channels
        || a.sample_rate_hz != 0. && b.sample_rate_hz != 0. && a.sample_rate_hz != b.sample_rate_hz
    {
        return None;
    }
    if a.scale == SPORE_SCALE_EXACT
        && b.scale == SPORE_SCALE_EXACT
        && (a.zero_code != b.zero_code || a.full_scale != b.full_scale)
    {
        return None;
    }
    if a.channels == 0 {
        a.channels = b.channels;
    }
    if a.sample_rate_hz == 0. {
        a.sample_rate_hz = b.sample_rate_hz;
    }
    if b.scale > a.scale {
        a.scale = b.scale;
        a.zero_code = b.zero_code;
        a.full_scale = b.full_scale;
    }
    Some(a)
}
impl Flow {
    pub fn accepts(&self, mode: &SporeMode) -> bool {
        self.modes
            .iter()
            .all(|(_, modes)| modes.iter().any(|m| m.accepts(mode)))
    }
    pub fn modes(&self) -> String {
        self.modes
            .iter()
            .map(|(name, modes)| {
                format!(
                    "{name} [{}]",
                    modes.iter().map(describe).collect::<Vec<_>>().join(" | ")
                )
            })
            .collect::<Vec<_>>()
            .join(" -> ")
    }
    pub fn choices(&self) -> Vec<SporeMode> {
        let mut choices = self.modes[0].1.clone();
        for (_, modes) in &self.modes[1..] {
            let mut next = Vec::<SporeMode>::new();
            for choice in choices {
                for candidate in modes.iter().filter_map(|m| intersect(choice, m)) {
                    if !next.iter().any(|m| {
                        (m.format, m.layout, m.channels, m.sample_rate_hz, m.scale)
                            == (
                                candidate.format,
                                candidate.layout,
                                candidate.channels,
                                candidate.sample_rate_hz,
                                candidate.scale,
                            )
                            && (m.scale != SPORE_SCALE_EXACT
                                || (m.zero_code, m.full_scale)
                                    == (candidate.zero_code, candidate.full_scale))
                    }) {
                        next.push(candidate);
                    }
                }
            }
            choices = next;
        }
        choices
    }

    pub fn mode(&self) -> Result<SporeMode> {
        // A consumer cannot supply calibration values the producer does not know.
        for mode in self.choices() {
            if mode.frame_bytes().is_some()
                && mode.sample_rate_hz > 0.
                && mode.scale != SPORE_SCALE_KNOWN
                && self.modes[0].1.iter().any(|source| {
                    source.accepts(&mode)
                        && (mode.scale != SPORE_SCALE_EXACT || source.scale == SPORE_SCALE_EXACT)
                })
            {
                return Ok(mode);
            }
        }
        Err(crate::Error::NoMode(format!(
            "no compatible concrete sample mode: {}",
            self.modes()
        )))
    }
}

pub(super) struct Plan {
    pub transmitter: Option<String>,
    pub missing: Vec<String>,
    pub flows: Vec<Flow>,
    pub routes: BTreeMap<String, Vec<String>>,
    pub order: Vec<String>,
    pub external: Vec<String>,
}

fn port(
    config: &Config<'_>,
    resources: &BTreeMap<String, Resource>,
    p: &Endpoint,
) -> Result<(bool, Vec<SporeMode>)> {
    match p.kind.as_str() {
        "signal-processor" => {
            let d = resources[&p.resource()]
                .descriptor()
                .expect("declared processor");
            let (output, spec) = d
                .outputs
                .get(&p.port)
                .map(|p| (true, p))
                .or_else(|| d.inputs.get(&p.port).map(|p| (false, p)))
                .ok_or_else(|| {
                    crate::Error::PortMissing(format!(
                        "unknown port '{}' bound to '{}'",
                        p.name(),
                        p.channel
                    ))
                })?;
            Ok((output, spec.modes.clone()))
        }
        "signal-device" => {
            if let Some(Resource::Device(device)) = resources.get(&p.resource()) {
                if let Backend::Sigmf(recording) = &device.backend {
                    if !(p.port == "iq_out") {
                        return Err(crate::Error::SigmfReadOnly(format!(
                            "{}: SigMF is read-only",
                            p.name()
                        )));
                    }
                    return Ok((true, vec![recording.mode]));
                }
                return Ok((
                    p.port == "iq_out",
                    vec![SporeMode {
                        format: SPORE_FMT_CS8,
                        channels: 1,
                        sample_rate_hz: 0.,
                        layout: SPORE_LAYOUT_INTERLEAVED,
                        scale: if p.port == "iq_in" {
                            SPORE_SCALE_KNOWN
                        } else {
                            SPORE_SCALE_ANY
                        },
                        zero_code: 0.,
                        full_scale: 0.,
                    }],
                ));
            }
            Ok((p.port == "iq_out", Vec::new()))
        }
        kind => {
            let input = kind == "audio-input";
            let cfg = if input {
                &config.audio_inputs[&p.id]
            } else {
                &config.audio_outputs[&p.id]
            };
            if !(!input || cfg.channels.unwrap_or(1) == 1) {
                return Err(crate::Error::Mono(format!(
                    "{}: only mono capture is supported",
                    p.name()
                )));
            }
            let formats = match cfg.format {
                Some(PcmFormat::F32) => &[SPORE_FMT_F32][..],
                Some(PcmFormat::S16) => &[SPORE_FMT_S16],
                None => &[SPORE_FMT_F32, SPORE_FMT_S16],
            };
            Ok((
                input,
                formats
                    .iter()
                    .map(|&format| SporeMode {
                        format,
                        channels: cfg.channels.unwrap_or(u32::from(input)),
                        sample_rate_hz: cfg.sample_rate_hz.unwrap_or(0).into(),
                        layout: SPORE_LAYOUT_INTERLEAVED,
                        scale: SPORE_SCALE_ANY,
                        zero_code: 0.,
                        full_scale: 0.,
                    })
                    .collect(),
            ))
        }
    }
}

impl Plan {
    fn terminal_channels<'a>(&'a self, flow: &'a Flow) -> impl Iterator<Item = &'a String> {
        flow.channels.iter().filter(|ch| {
            !self.routes.contains_key(*ch) && !flow.sinks.iter().any(|port| &port.channel == *ch)
        })
    }

    /// Keep paths to healthy sinks, including terminal queues read directly from JS or Rust.
    pub fn survivors(&self, active: &[String], mut failed: BTreeSet<String>) -> Vec<String> {
        for id in active.iter().rev() {
            if failed.contains(id) {
                for f in self.flows.iter().filter(|f| f.source.resource() == *id) {
                    failed.extend(f.sinks.iter().map(|p| p.resource()));
                }
            }
        }
        let mut keep = BTreeSet::new();
        for id in active {
            if failed.contains(id) {
                continue;
            }
            let mut outputs = self
                .flows
                .iter()
                .filter(|f| f.source.resource() == *id)
                .peekable();
            if outputs.peek().is_none()
                || outputs.any(|f| {
                    self.terminal_channels(f).next().is_some()
                        || f.sinks.iter().any(|sink| keep.contains(&sink.resource()))
                })
            {
                keep.insert(id.clone());
            }
        }
        active
            .iter()
            .filter(|id| keep.contains(*id))
            .cloned()
            .collect()
    }
    pub fn channels_for(&self, resources: &[String]) -> BTreeSet<String> {
        let mut selected = BTreeSet::new();
        for f in self
            .flows
            .iter()
            .filter(|f| resources.contains(&f.source.resource()))
        {
            selected.insert(f.source.channel.clone());
            selected.extend(
                f.sinks
                    .iter()
                    .filter(|p| resources.contains(&p.resource()))
                    .map(|p| p.channel.clone()),
            );
            selected.extend(self.terminal_channels(f).cloned());
        }
        loop {
            let before = selected.len();
            for (src, dst) in &self.routes {
                if dst.iter().any(|ch| selected.contains(ch)) {
                    selected.insert(src.clone());
                }
            }
            if selected.len() == before {
                return selected;
            }
        }
    }
    pub fn ports(&self, id: &str) -> BTreeMap<&str, &str> {
        self.flows
            .iter()
            .flat_map(|f| std::iter::once(&f.source).chain(&f.sinks))
            .filter(|p| p.resource() == id)
            .map(|p| (p.port.as_str(), p.channel.as_str()))
            .collect()
    }
    pub fn new(
        config: &Config<'_>,
        graph: &GraphConfig,
        resources: &BTreeMap<String, Resource>,
        slots: &Slots,
    ) -> Result<Self> {
        let mut routes: BTreeMap<_, _> = config
            .pipes
            .iter()
            .filter(|(s, _)| graph.channels.contains(*s))
            .map(|(s, d)| (s.clone(), d.clone()))
            .collect();
        let mut sources = Vec::new();
        let mut sinks = Vec::new();
        let mut dependencies = BTreeMap::<String, BTreeSet<String>>::new();
        let mut external = BTreeSet::new();
        let mut transmitter = None;
        for p in &graph.ports {
            let (output, modes) = port(config, resources, p)?;
            if p.kind == "signal-device" && p.port == "iq_in" {
                if transmitter.is_some() {
                    return Err(crate::Error::Transmitter);
                }
                if !(!graph.ports.iter().any(|other| {
                    other.kind == p.kind && other.id == p.id && other.port == "iq_out"
                })) {
                    return Err(crate::Error::Duplex(format!(
                        "{} cannot receive and transmit in the same graph",
                        p.resource()
                    )));
                };
                transmitter = Some(p.resource());
            }
            if resources.contains_key(&p.resource()) {
                dependencies.entry(p.resource()).or_default();
            } else {
                let adapter = &config.signal_devices[&p.id].backend;
                external.insert(format!("{}.{} ({adapter})", p.kind, p.id));
            }
            if output {
                sources.push((p, modes));
            } else {
                if routes.contains_key(&p.channel) {
                    return Err(crate::Error::PipeSource(format!(
                        "input '{}' bound to pipe source '{}': reader reserved for pipe",
                        p.name(),
                        p.channel
                    )));
                }
                sinks.push((p, modes));
            }
        }
        let mut missing = Vec::new();
        for id in dependencies.keys() {
            let Some(d) = resources[id].descriptor() else {
                continue;
            };
            for (name, _) in d
                .inputs
                .iter()
                .chain(&d.outputs)
                .filter(|(_, p)| p.required)
            {
                if !graph
                    .ports
                    .iter()
                    .any(|p| p.resource() == *id && &p.port == name)
                {
                    missing.push(format!("{id}.{name}"));
                }
            }
        }
        let mut ownership = BTreeMap::new();
        let mut flows = Vec::new();
        for (src, source_modes) in sources {
            let mut queue = vec![src.channel.clone()];
            let mut channels = Vec::new();
            while let Some(ch) = queue.pop() {
                if let Some(other) = ownership.insert(ch.clone(), src.name()) {
                    return Err(crate::Error::Producers(format!(
                        "channel '{ch}' has multiple sample paths from '{other}' and '{}'",
                        src.name()
                    )));
                }
                if let Some(dst) = routes.get(&ch) {
                    queue.extend(dst.iter().cloned());
                }
                channels.push(ch);
            }
            let mut flow = Flow {
                source: src.clone(),
                pool_count: 0,
                modes: vec![(src.name(), source_modes)],
                channels,
                sinks: vec![],
            };
            for (dst, modes) in &sinks {
                if flow.channels.contains(&dst.channel) {
                    flow.sinks.push((*dst).clone());
                    flow.modes.push((dst.name(), modes.clone()));
                    if resources.contains_key(&src.resource())
                        && resources.contains_key(&dst.resource())
                    {
                        dependencies
                            .get_mut(&src.resource())
                            .unwrap()
                            .insert(dst.resource());
                    }
                }
            }
            flows.push(flow);
        }
        for (p, _) in sinks {
            if !ownership.contains_key(&p.channel) {
                return Err(crate::Error::MissingProducer(format!(
                    "input '{}' on '{}' has no stream producer",
                    p.name(),
                    p.channel
                )));
            }
        }
        if ownership.len() != graph.channels.len() {
            return Err(crate::Error::StreamBranch);
        }
        let mut order = Vec::new();
        while !dependencies.is_empty() {
            let next = dependencies
                .iter()
                .find(|(_, d)| d.is_empty())
                .map(|(id, _)| id.clone());
            let Some(id) = next else {
                return Err(crate::Error::Cycle(format!(
                    "cyclic signal-processor dependencies: {:?}",
                    dependencies.keys()
                )));
            };
            dependencies.remove(&id);
            for downstream in dependencies.values_mut() {
                downstream.remove(&id);
            }
            order.push(id);
        }
        // An unpublished output dedicated to another graph's native consumer attaches with that graph.
        let other_inputs: BTreeSet<_> = config
            .signal_graphs
            .values()
            .flat_map(|g| &g.ports)
            .filter(|p| port(config, resources, p).is_ok_and(|(output, _)| !output))
            .map(|p| &p.channel)
            .collect();
        let mut channels: BTreeSet<_> = graph.ports.iter().map(|p| p.channel.clone()).collect();
        channels.extend(
            graph
                .channels
                .iter()
                .filter(|id| {
                    !routes.contains_key(*id)
                        && (slots[*id].published || !other_inputs.contains(*id))
                })
                .cloned(),
        );
        loop {
            let before = channels.len();
            for (src, dst) in &routes {
                if dst.iter().any(|d| channels.contains(d)) {
                    channels.insert(src.clone());
                }
            }
            if channels.len() == before {
                break;
            }
        }
        for flow in &mut flows {
            // Reserve enough to evict a full drop queue even after another declared branch attaches.
            let mut count = 2usize;
            for ch in &flow.channels {
                let cap = match slots[ch].buffer {
                    channel::Buffer::Block(n) => n,
                    channel::Buffer::DropOldest(n) => n.get(),
                };
                count = count
                    .checked_add(cap)
                    .and_then(|n| n.checked_add(2))
                    .ok_or(crate::Error::PoolOverflow)?;
            }
            flow.pool_count = count;
            flow.channels.retain(|ch| channels.contains(ch));
        }
        routes.retain(|_, dst| {
            dst.retain(|ch| channels.contains(ch));
            !dst.is_empty()
        });
        Ok(Self {
            transmitter,
            flows,
            routes,
            order,
            missing,
            external: external.into_iter().collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn actual_iq_mode_is_preserved_and_all_branches_must_accept_it() {
        let actual = SporeMode {
            format: SPORE_FMT_CS8,
            layout: SPORE_LAYOUT_INTERLEAVED,
            channels: 1,
            sample_rate_hz: 2_400_000.,
            scale: SPORE_SCALE_EXACT,
            zero_code: 0.,
            full_scale: 128.,
        };
        let any = SporeMode {
            channels: 0,
            sample_rate_hz: 0.,
            scale: SPORE_SCALE_KNOWN,
            ..actual
        };
        let ep = Endpoint {
            kind: "signal-processor".into(),
            id: "receiver".into(),
            port: "iq_in".into(),
            channel: "iq".into(),
        };
        let mut flow = Flow {
            source: ep,
            pool_count: 2,
            sinks: vec![],
            channels: vec![],
            modes: vec![
                ("source.iq_out".into(), vec![actual]),
                ("receiver.iq_in".into(), vec![any]),
            ],
        };
        assert!(flow.mode().unwrap().same_actual_mode(&actual));
        for other in [
            SporeMode {
                format: SPORE_FMT_CU8,
                ..actual
            },
            SporeMode {
                layout: 9,
                ..actual
            },
            SporeMode {
                sample_rate_hz: 96_000.,
                ..actual
            },
            SporeMode {
                channels: 2,
                ..actual
            },
            SporeMode {
                full_scale: 127.,
                ..actual
            },
        ] {
            flow.modes[1].1 = vec![other];
            let diagnostic = flow.mode().err().unwrap().to_string();
            assert!(
                diagnostic.contains("source.iq_out")
                    && diagnostic.contains("receiver.iq_in")
                    && diagnostic.contains("CS8")
            );
            if other.format == SPORE_FMT_CU8 {
                assert!(diagnostic.contains("CU8"));
            }
        }
        flow.modes[0].1 = vec![SporeMode {
            scale: SPORE_SCALE_ANY,
            ..actual
        }];
        flow.modes[1].1 = vec![actual];
        assert!(
            flow.mode().is_err(),
            "an input must not invent missing producer calibration"
        );
    }
}
