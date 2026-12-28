mod access;
pub use access::AccessManager;
mod agents;
mod bindings;
mod channels;
pub use channels::{ChannelHandle, ChannelSender};
pub mod config;
mod databases;
mod error;
mod execution;
mod executor;
pub mod http;
pub mod instance;
mod memory;
pub mod metrics;
mod models;
pub mod module;
mod pipe;
mod pool;
pub mod scheduler;
mod tools;
pub use signal::{graph as signal_graph, processor as signal_processor};

use anyhow::{Context as _, Result};
use bindings::Registry;
use channel::Channel;

pub type Message = message::Message<Arc<signal::stream::StreamBlock>>;
pub type Fields = message::Fields<Arc<signal::stream::StreamBlock>>;
pub type Field = message::Field<Arc<signal::stream::StreamBlock>>;
use config::Config;
use futures_util::{
    FutureExt,
    stream::{FuturesUnordered, StreamExt},
};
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
    call_notifications: executor::hooks::Queue,
    tool_instances: tools::Instances,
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
            tool_instances: tools::Instances::new(&config.tools),
            config,
            channels,
            published_channels: Arc::new(published_channels),
            stream_slots: Arc::new(slots),
            call_notifications: Default::default(),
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
                Ok((id.clone(), Arc::new(client)))
            })
            .collect::<Result<std::collections::BTreeMap<_, _>>>()?;
        let models = models::load_models(&config.models, &http_clients)?;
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
        let mut agents = agents::Registry::new(config, &volumes, &http_clients)?;
        if let Some(settings) = &config.system_database {
            agents.system_database = Some(Arc::new(databases::open_system(settings).await?));
        }
        let memories =
            memory::Registry::open(config, agents.system_database.as_ref(), &models).await?;
        let resources = bindings::Resources {
            agents,
            contexts: Default::default(),
            execution: execution::ExecutionContext::root(config.access.anonymous()),
            shared: bindings::Shared {
                #[cfg(all(test, target_os = "linux"))]
                probe: None,
                signals,
                http_clients: Arc::new(http_clients),
                volumes,
                models,
                databases,
                memories,
                metrics: config.metrics.clone(),
            },
        };
        self.validate_hooks(&resources, &stop).await?;
        self.validate_http(&resources, &stop).await?;
        resources.agents.register_configured(config).await?;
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
        self.resources.shared.volumes.clone()
    }

    /// Keep a handle before calling run to revoke grants on a live runtime.
    pub fn access_manager(&self) -> Arc<AccessManager> {
        self.runtime.config.access.clone()
    }

    pub fn dispatcher(&self) -> http::Dispatcher {
        self.dispatcher.clone()
    }

    pub async fn run(self, mut stop: watch::Receiver<bool>) -> Result<()> {
        let tools = self.runtime.config.tools.clone();
        // Both controller loss and worker failure must wake the same JS waiters.
        let (shutdown, signal) = watch::channel(false);
        let mut run = Box::pin(self.run_inner(signal, &shutdown));
        let result = tokio::select! {
            biased;
            changed = stop.wait_for(|v| *v) => {
                let controller = changed.map(drop).context("stop signal disconnected");
                shutdown.send_replace(true);
                run.await.and(controller)
            }
            result = &mut run => result,
        };
        tools::shutdown(&tools).await;
        result
    }

    async fn run_inner(
        self,
        mut stop: watch::Receiver<bool>,
        shutdown: &watch::Sender<bool>,
    ) -> Result<()> {
        let Self {
            processors: _processors,
            mut runtime,
            resources,
            dispatcher: _dispatcher,
            mut requests,
        } = self;
        let (sender, notices) = tokio::sync::mpsc::channel(64);
        let sender = Rc::new(sender);
        runtime.call_notifications = Rc::downgrade(&sender);
        resources.agents.store.borrow_mut().notifications = runtime.call_notifications.clone();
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
        let mut initial = Vec::new();
        if resources.agents.persists_records() {
            initial = scheduler.poll(Instant::now());
            resources.agents.restore_records(config, &initial)?;
            resources
                .agents
                .restore_database_queue(config, &initial)
                .await?;
            resources.agents.save_restored_agents().await?;
            resources.agents.clean_artifacts(None).await;
        }
        let (mut pool, mut registry_queue) = pool::Pool::start(&runtime, &resources)?;
        let mut active = FuturesUnordered::new();
        let (notifications, worker) = executor::hooks::queue();
        let call_worker = runtime.observe_calls(notices, &resources, stop.clone());
        let worker = async move {
            tokio::join!(worker, call_worker);
        };
        tokio::pin!(worker);
        // A beforeStart hook may synchronously request a durable agent or context.
        let started = {
            let startup = resources
                .agents
                .start_configured(&runtime, &resources, &stop);
            tokio::pin!(startup);
            loop {
                tokio::select! {
                    result = &mut startup => break result,
                    () = async { registry_queue.as_mut().unwrap().step().await }, if registry_queue.is_some() => {}
                }
            }
        };
        if let Err(error) = started {
            if let Some(queue) = registry_queue {
                queue.shutdown().await;
            }
            resources.agents.shutdown();
            let disposed = resources.agents.record_disposals().await;
            drop(notifications);
            drop(sender);
            worker.await;
            disposed?;
            return Err(error);
        }
        // Save task checkpoints before a stopped JS hook can be mistaken for a denial.
        let mut agents = Box::pin(runtime.run_agents(&resources, handler_signal.clone()));
        let disposals = resources.agents.record_disposals();
        tokio::pin!(disposals);
        let mut disposal_failed = false;
        let mut failure = None;
        let mut graphs = resources.shared.signals.active();
        let mut closed = pool.closed_workers();
        let stopping = loop {
            if *stop.borrow() {
                break true;
            }
            let launches = scheduler.poll(Instant::now());
            for instance in &launches {
                resources
                    .agents
                    .track_persistent_group(&config.groups[&instance.group_id], instance.id);
            }
            for instance in initial.drain(..).chain(launches) {
                let group = &config.groups[&instance.group_id];
                let stop = stop.clone();
                let mut resources = resources.clone();
                resources.execution = execution::ExecutionContext::root(
                    config.access.instance(&group.id, instance.id),
                );
                let metrics = config.metrics.instances.get(&group.id);
                let notifications = notifications.clone();
                let pool = &pool;
                let runtime = &runtime;
                active.push(async move {
                    let mut run = metrics.map(|m| m.start());
                    info!(id = ?instance.id, group = %group.id, "Starting instance");
                    let result = async {
                        use executor::hooks::Point;
                        let check = runtime
                            .run_hooks(
                                Point::BeforeStart,
                                &instance,
                                &resources,
                                &stop,
                                &notifications,
                            )
                            .await;
                        if *stop.borrow() {
                            return Ok(ExitReason::Stopped);
                        }
                        check?;
                        let after_ready = runtime.run_hooks(
                            Point::AfterReady,
                            &instance,
                            &resources,
                            &stop,
                            &notifications,
                        );
                        let observe = config.instance_hooks.get(&group.id).is_some_and(|hooks| {
                            hooks.iter().any(|hook| hook.point == Point::AfterReady)
                        });
                        let calls = config.instance_tools.get(&group.id).map(|selected| {
                            runtime.tool_calls(
                                tools::Selection::Instance(selected.clone()),
                                &resources,
                                &stop,
                            )
                        });
                        pool.run(
                            group,
                            instance.id,
                            resources.execution.clone(),
                            stop.clone(),
                            calls,
                            observe.then(|| after_ready.boxed_local()),
                        )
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
                && ((config.agents.is_empty()
                    && config.http_servers.is_empty()
                    && pipes.is_empty()
                    && graphs.as_ref().is_none_or(|rx| *rx.borrow() == 0))
                    || failure.is_some())
            {
                break false;
            }
            tokio::select! {
                Some(worker) = closed.next() => {
                    failure = Some(anyhow::Error::msg(worker));
                    break true;
                }
                () = async { registry_queue.as_mut().unwrap().step().await }, if registry_queue.is_some() => {}
                result = &mut disposals => {
                    disposal_failed = true;
                    failure = result.err();
                    break true;
                }
                () = &mut agents => unreachable!("agent scheduler exited"),
                () = &mut worker => unreachable!("notification sender still alive"),
                changed = async { graphs.as_mut().unwrap().changed().await }, if graphs.is_some() => {
                    if let Err(err) = changed.context("signal graph controller disconnected") {
                        failure = Some(err);
                        break true;
                    }
                }
                Some(()) = pipes.next(), if !pipes.is_empty() => {}
                Some(request) = requests.recv() => {
                    handlers.push(runtime.handle_http(request, &resources, handler_signal.clone()));
                }
                Some(()) = handlers.next(), if !handlers.is_empty() => {}
                _ = stop.changed() => {}
                () = async { if let Some(at) = deadline { tokio::time::sleep_until(at.into()).await; } }, if deadline.is_some() => {}
                Some((id, metrics, result)) = active.next(), if !active.is_empty() => {
                    // A lost worker may already have committed effects for several instances.
                    if *stop.borrow() || result.as_ref().is_err_and(|e| e.is::<pool::WorkerLost>()) {
                        if let Err(err) = result {
                            failure = Some(err);
                        }
                        break true;
                    }
                    let reason = result.as_ref().copied().unwrap_or(ExitReason::Failed);
                    resources.agents.instance_exit(&format!("instance:{}", id.0));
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
        };
        drop(closed);
        let running = scheduler.shutdown();
        debug!(?running, "Stopping instances");
        drop(requests);
        if stopping {
            shutdown.send_replace(true);
        }
        // Release tree usage locks held by interrupted model turns before draining writes.
        drop(agents);
        if let Some(queue) = registry_queue {
            queue.shutdown().await;
        }
        resources.agents.shutdown();
        if !disposal_failed && let Err(error) = disposals.await {
            failure.get_or_insert(error);
        }
        drop(pipes);
        resources.shared.signals.stop_all().await;
        stop_handlers.send_replace(true);
        while let Some((_id, _, result)) = active.next().await {
            if let Err(error) = result {
                failure.get_or_insert(error);
            }
        }
        drop(active);
        while handlers.next().await.is_some() {}
        drop(notifications);
        drop(sender);
        if !stopping {
            worker.await;
        } else if tokio::time::timeout(std::time::Duration::from_secs(5), worker)
            .await
            .is_err()
        {
            tracing::warn!("agent cleanup hooks timed out");
        }
        let joined = pool.join();
        failure.map_or(joined, Err)
    }
}
