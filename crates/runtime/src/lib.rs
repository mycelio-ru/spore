mod bindings;
mod channels;
pub use channels::{ChannelHandle, ChannelSender};
pub mod config;
mod databases;
mod executor;
pub mod http;
pub mod instance;
pub mod metrics;
mod models;
pub mod module;
mod pipe;
pub mod scheduler;
pub use signal::{graph as signal_graph, processor as signal_processor};

use anyhow::{Context as _, Result};
use bindings::{ChannelAccess, Registry};
use channel::Channel;

pub type Message = message::Message<Arc<signal::stream::StreamBlock>>;
pub type Fields = message::Fields<Arc<signal::stream::StreamBlock>>;
pub type Field = message::Field<Arc<signal::stream::StreamBlock>>;
use config::Config;
use executor::Executor;
use futures_util::stream::{FuturesUnordered, StreamExt};
use instance::InstanceId;
use scheduler::{ExitReason, Scheduler};
use std::collections::BTreeMap;
use std::time::Instant;
use std::{rc::Rc, sync::Arc};
use tokio::sync::watch;
use tracing::{debug, error, info};

pub type Volumes =
    std::sync::Arc<std::collections::BTreeMap<String, std::sync::Arc<volume::Volume>>>;

pub struct Runtime {
    config: Config,
    channels: BTreeMap<String, ChannelHandle>,
    published_channels: Registry,
    stream_slots: signal_graph::Slots,
}

impl Runtime {
    pub fn new(config: Config) -> Self {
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
            if settings.kind == config::ChannelType::Signal {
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
        Self {
            config,
            channels,
            published_channels: Rc::new(published_channels),
            stream_slots: Arc::new(slots),
        }
    }

    /// Ordinary queues are shared with JS instances, HTTP handlers and pipes.
    pub fn channel_handle(&self, id: &str) -> Option<&ChannelHandle> {
        self.channels.get(id)
    }

    /// Access a message channel with an unreserved reader.
    pub fn channel(&self, id: &str) -> Option<Arc<Channel<InstanceId, crate::Message>>> {
        self.channels.get(id)?.message()?.reader().cloned()
    }

    /// Open the current (or first future) stream generation for native observation.
    pub fn stream_reader(&self, id: &str) -> Option<signal_graph::StreamReader> {
        let slot = self.stream_slots.get(id)?;
        (!slot.pipe_source).then(|| slot.open())
    }

    pub fn channel_sender(&self, id: &str) -> Option<ChannelSender> {
        self.channels.get(id)?.message().cloned()
    }

    pub async fn run(self, stop: watch::Receiver<bool>) -> Result<()> {
        self.prepare(stop.clone()).await?.run(stop).await
    }

    pub async fn prepare(self, stop: watch::Receiver<bool>) -> Result<PreparedRuntime> {
        let config = &self.config;
        let processors = signal_processor::load(&config.signal_processors)?;
        let models = models::load_models(&config.models)?;
        let volumes = config
            .volumes
            .iter()
            .map(|(id, settings)| {
                let instruments = config.metrics.volumes.get(id).cloned().unwrap_or_default();
                let volume = volume::Volume::open_with_metrics(
                    &settings.path,
                    settings.read_only,
                    instruments,
                )
                .with_context(|| format!("open volume '{id}' at {}", settings.path.display()))?;
                Ok((id.clone(), std::sync::Arc::new(volume)))
            })
            .collect::<Result<std::collections::BTreeMap<_, _>>>()?;
        let volumes = Volumes::new(volumes);
        let databases = databases::load(&config.databases, &config.metrics).await?;
        let http_clients = config
            .http_clients
            .iter()
            .map(|(id, options)| {
                let client = options
                    .build()
                    .with_context(|| format!("build http-client '{id}'"))?;
                Ok((id.clone(), Rc::new(client)))
            })
            .collect::<Result<std::collections::BTreeMap<_, _>>>()?;
        let signals = Arc::new(signal_graph::Signals::new(
            signal_graph::Config {
                config_dir: &config.config_dir,
                signal_devices: &config.signal_devices,
                audio_inputs: &config.audio_inputs,
                audio_outputs: &config.audio_outputs,
                signal_graphs: &config.signal_graphs,
                pipes: &config.pipes,
            },
            processors.clone(),
            self.stream_slots.clone(),
            stop.clone(),
        )?);
        let resources = bindings::Resources {
            signals,
            http_clients: Rc::new(http_clients),
            volumes,
            models,
            databases,
            metrics: config.metrics.clone(),
        };
        self.validate_http(&resources, &stop).await?;
        let capacity = config
            .http_servers
            .iter()
            .fold(0usize, |n, s| n.saturating_add(s.limits.max_in_flight))
            .clamp(1, tokio::sync::Semaphore::MAX_PERMITS);
        let (dispatcher, requests) = http::Dispatcher::new(capacity);
        Ok(PreparedRuntime {
            processors,
            runtime: self,
            resources,
            dispatcher,
            requests,
        })
    }
}

pub struct PreparedRuntime {
    processors: BTreeMap<String, signal_processor::SignalProcessor>,
    runtime: Runtime,
    resources: bindings::Resources,
    dispatcher: http::Dispatcher,
    requests: tokio::sync::mpsc::Receiver<http::Invocation>,
}

impl PreparedRuntime {
    pub fn signal_processor(&mut self, id: &str) -> Option<&mut signal_processor::SignalProcessor> {
        self.processors.get_mut(id)
    }

    pub fn volumes(&self) -> Volumes {
        self.resources.volumes.clone()
    }

    pub fn dispatcher(&self) -> http::Dispatcher {
        self.dispatcher.clone()
    }

    pub async fn run(self, mut stop: watch::Receiver<bool>) -> Result<()> {
        let Self {
            processors: _processors,
            runtime,
            resources,
            dispatcher: _dispatcher,
            mut requests,
        } = self;
        let config = &runtime.config;
        let mut handlers = FuturesUnordered::new();
        let (stop_handlers, handler_signal) = watch::channel(false);
        let mut pipes = FuturesUnordered::new();
        for (src, dst) in &config.pipes {
            if runtime.stream_slots.contains_key(src) {
                continue;
            }
            pipes.push(pipe::run(
                &runtime.channels[src],
                dst.iter().map(|id| &runtime.channels[id]),
                stop.clone(),
            ));
        }
        let mut scheduler = Scheduler::new(config, Instant::now());
        let mut active = FuturesUnordered::new();
        let mut failure = None;
        let mut graphs = resources.signals.active();
        loop {
            if *stop.borrow() {
                drop(pipes);
                resources.signals.stop_all().await;
                stop_handlers.send_replace(true);
                let stopping = scheduler.shutdown();
                debug!(?stopping, "Stopping instances");
                while let Some((_id, _, result)) = active.next().await {
                    if let Err(error) = result {
                        failure.get_or_insert(error);
                    }
                }
                while handlers.next().await.is_some() {}
                return failure.map_or(Ok(()), Err);
            }
            for instance in scheduler.poll(Instant::now()) {
                let group = &config.groups[&instance.group_id];
                let stop = stop.clone();
                let access = ChannelAccess {
                    id: instance.id,
                    channels: runtime.published_channels.clone(),
                };
                let resources = resources.clone();
                let metrics = config.metrics.instances.get(&group.id);
                active.push(async move {
                    let mut run = metrics.map(|m| m.start());
                    info!(id = ?instance.id, group = %group.id, "Starting instance");
                    let result = async {
                        Executor::new(&config.module_dir, group, stop, access, resources)?
                            .run()
                            .await
                    }
                    .await
                    .with_context(|| {
                        format!(
                            "instance {:?} in group '{}' ({})",
                            instance.id,
                            group.id,
                            group.module.entrypoint.display()
                        )
                    });
                    if let Some(run) = &mut run {
                        run.reason = match &result {
                            Ok(ExitReason::Completed) => "completed",
                            Ok(ExitReason::Stopped) => "stopped",
                            _ => "failed",
                        };
                    }
                    (instance.id, metrics, result)
                });
            }
            let deadline = scheduler.next_start();
            if active.is_empty()
                && deadline.is_none()
                && ((config.http_servers.is_empty()
                    && pipes.is_empty()
                    && graphs.as_ref().is_none_or(|rx| *rx.borrow() == 0))
                    || failure.is_some())
            {
                resources.signals.stop_all().await;
                stop_handlers.send_replace(true);
                while handlers.next().await.is_some() {}
                return failure.map_or(Ok(()), Err);
            }
            tokio::select! {
                changed = async { graphs.as_mut().unwrap().changed().await }, if graphs.is_some() => {
                    changed.context("signal graph controller disconnected")?;
                }
                Some(()) = pipes.next(), if !pipes.is_empty() => {}
                Some(request) = requests.recv() => {
                    handlers.push(runtime.handle_http(request, &resources, handler_signal.clone()));
                }
                Some(()) = handlers.next(), if !handlers.is_empty() => {}
                changed = stop.changed() => { changed.context("stop signal disconnected")?; }
                () = async { if let Some(at) = deadline { tokio::time::sleep_until(at.into()).await; } }, if deadline.is_some() => {}
                Some((id, metrics, result)) = active.next(), if !active.is_empty() => {
                    let reason = result.as_ref().copied().unwrap_or(ExitReason::Failed);
                    let retry = scheduler.on_exit(id, reason, Instant::now());
                    if retry && let Some(metrics) = metrics { metrics.restart(); }
                    match result {
                        Ok(_) => info!(?id, "Instance completed"),
                        Err(err) => {
                            error!(?id, retry, "{err:#}");
                            if !retry { failure = Some(err); }
                        }
                    }
                }
            }
        }
    }
}
