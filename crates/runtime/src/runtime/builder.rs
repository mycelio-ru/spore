use super::{PreparedRuntime, Runtime, Volumes};
use crate::Result;
use crate::{
    ChannelHandle, ChannelType, Settings, agents,
    bindings::{Registry, Resources, Shared},
    execution, http, memory, models, signal_graph, signal_processor,
};
use agent::databases;
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::watch;

pub(super) struct Channels {
    pub channels: BTreeMap<String, ChannelHandle>,
    pub published_channels: Registry,
    pub stream_slots: signal_graph::Slots,
}

pub(super) fn channels(config: &Settings) -> Channels {
    let mut channels = BTreeMap::new();
    let mut published_channels = BTreeMap::new();
    let mut slots = BTreeMap::new();
    let mut incoming = BTreeMap::new();
    for dst in config.pipes.values().flatten() {
        *incoming.entry(dst).or_insert(0) += 1;
    }
    for (id, settings) in &config.channels {
        let metrics = config.metrics.channels.get(id).cloned().unwrap_or_default();
        let source = config.pipes.contains_key(id);
        if settings.kind == ChannelType::Signal {
            slots.insert(
                id.clone(),
                signal_graph::Slot::new(settings.buffer, metrics, settings.publish, source),
            );
            continue;
        }
        let channel = ChannelHandle::new(
            settings,
            metrics,
            source,
            incoming.get(id).copied().unwrap_or_default(),
        );
        if settings.publish {
            published_channels.insert(id.clone(), channel.clone());
        }
        channels.insert(id.clone(), channel);
    }
    Channels {
        channels,
        published_channels: Arc::new(published_channels),
        stream_slots: Arc::new(slots),
    }
}

#[cfg_attr(test, derive(Default))]
pub struct Subsystems {
    pub processors: BTreeMap<String, signal_processor::SignalProcessor>,
    pub agents: agents::Registry,
    pub signals: Arc<signal_graph::Signals>,
    pub http_clients: Arc<BTreeMap<String, Arc<::http::NamedClient>>>,
    pub volumes: Volumes,
    pub models: models::ModelRegistry,
    pub databases: databases::Databases,
    pub memories: Option<Arc<memory::Registry>>,
}

impl Runtime {
    pub async fn bind(
        self,
        loaded: Subsystems,
        stop: &watch::Receiver<bool>,
    ) -> Result<PreparedRuntime> {
        let runtime = self;
        let config = &runtime.config;
        let Subsystems {
            processors,
            agents,
            signals,
            http_clients,
            volumes,
            models,
            databases,
            memories,
        } = loaded;
        let shared = Shared {
            handlers: config.handlers.clone(),
            #[cfg(all(test, target_os = "linux"))]
            probe: None,
            signals,
            http_clients,
            volumes,
            models,
            databases,
            memories,
            metrics: config.metrics.clone(),
        };
        let resources = Resources {
            agents,
            contexts: Default::default(),
            execution: execution::ExecutionContext::root(config.access.anonymous()),
            shared,
        };
        runtime.validate_hooks(&resources, stop).await?;
        runtime.validate_http(&resources, stop).await?;
        resources.agents.register_configured(&config.agents).await?;
        let capacity = config
            .http_servers
            .iter()
            .fold(0usize, |n, s| n.saturating_add(s.limits.max_in_flight))
            .clamp(1, tokio::sync::Semaphore::MAX_PERMITS);
        let (dispatcher, requests) = http::Dispatcher::new(capacity);
        Ok(PreparedRuntime {
            processors,
            runtime,
            resources,
            dispatcher,
            requests,
        })
    }
}
