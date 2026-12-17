mod bindings;
pub mod config;
mod databases;
mod executor;
pub mod http;
pub mod instance;
pub mod metrics;
mod models;
pub mod module;
pub mod scheduler;

use anyhow::{Context as _, Result};
use bindings::{ChannelAccess, Registry};
use channel::Channel;
use config::Config;
use executor::Executor;
use futures_util::stream::{FuturesUnordered, StreamExt};
use instance::InstanceId;
use scheduler::{ExitReason, Scheduler};
use std::time::Instant;
use std::{cell::RefCell, rc::Rc};
use tokio::sync::watch;
use tracing::{debug, error, info};

pub type Volumes =
    std::sync::Arc<std::collections::BTreeMap<String, std::sync::Arc<volume::Volume>>>;

pub struct Runtime {
    config: Config,
    channels: Registry,
}

impl Runtime {
    pub fn new(config: Config) -> Self {
        let channels = Registry::new(
            config
                .channels
                .iter()
                .map(|(id, buffer)| {
                    let metrics = config.metrics.channels.get(id).cloned().unwrap_or_default();
                    let channel = Channel::with_metrics(*buffer, metrics);
                    (id.clone(), Rc::new(RefCell::new(channel)))
                })
                .collect(),
        );
        Self { config, channels }
    }

    /// Access a configured channel from a native frame source or consumer.
    pub fn channel(&self, id: &str) -> Option<Rc<RefCell<Channel<InstanceId>>>> {
        self.channels.get(id).cloned()
    }

    pub async fn run(self, stop: watch::Receiver<bool>) -> Result<()> {
        self.prepare(stop.clone()).await?.run(stop).await
    }

    pub async fn prepare(self, stop: watch::Receiver<bool>) -> Result<PreparedRuntime> {
        let config = &self.config;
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
        let resources = bindings::Resources {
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
            runtime: self,
            resources,
            dispatcher,
            requests,
        })
    }
}

pub struct PreparedRuntime {
    runtime: Runtime,
    resources: bindings::Resources,
    dispatcher: http::Dispatcher,
    requests: tokio::sync::mpsc::Receiver<http::Invocation>,
}

impl PreparedRuntime {
    pub fn volumes(&self) -> Volumes {
        self.resources.volumes.clone()
    }

    pub fn dispatcher(&self) -> http::Dispatcher {
        self.dispatcher.clone()
    }

    pub async fn run(self, mut stop: watch::Receiver<bool>) -> Result<()> {
        let Self {
            runtime,
            resources,
            dispatcher: _dispatcher,
            mut requests,
        } = self;
        let config = &runtime.config;
        let mut handlers = FuturesUnordered::new();
        let (stop_handlers, handler_signal) = watch::channel(false);
        let mut scheduler = Scheduler::new(config, Instant::now());
        let mut active = FuturesUnordered::new();
        let mut failure = None;
        loop {
            if *stop.borrow() {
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
                    channels: runtime.channels.clone(),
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
                && (config.http_servers.is_empty() || failure.is_some())
            {
                stop_handlers.send_replace(true);
                while handlers.next().await.is_some() {}
                return failure.map_or(Ok(()), Err);
            }
            tokio::select! {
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
