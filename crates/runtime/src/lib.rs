mod bindings;
pub mod config;
mod databases;
mod executor;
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

    pub async fn run(self, mut stop: watch::Receiver<bool>) -> Result<()> {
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
        let volumes = Rc::new(volumes);
        let databases = databases::load(&config.databases, &config.metrics).await?;
        let resources = bindings::Resources {
            volumes,
            models,
            databases,
            metrics: config.metrics.clone(),
        };
        let mut scheduler = Scheduler::new(config, Instant::now());
        let mut active = FuturesUnordered::new();
        let mut failure = None;
        loop {
            if *stop.borrow() {
                let stopping = scheduler.shutdown();
                debug!(?stopping, "Stopping instances");
                while let Some((_id, _, result)) = active.next().await {
                    if let Err(error) = result {
                        failure.get_or_insert(error);
                    }
                }
                return failure.map_or(Ok(()), Err);
            }
            for instance in scheduler.poll(Instant::now()) {
                let group = &config.groups[&instance.group_id];
                let stop = stop.clone();
                let access = ChannelAccess {
                    id: instance.id,
                    channels: self.channels.clone(),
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
            if active.is_empty() && deadline.is_none() {
                return failure.map_or(Ok(()), Err);
            }
            tokio::select! {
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
