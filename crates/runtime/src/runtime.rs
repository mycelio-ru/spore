mod builder;
mod control;
pub use builder::Subsystems;
pub use control::Controller;

use crate::Result;
use crate::{
    AccessManager, ChannelHandle, ChannelSender, Settings,
    bindings::{self, Registry},
    execution, executor, http,
    instance::InstanceId,
    pipe, pool,
    scheduler::{ExitReason, Scheduler},
    signal_graph, signal_processor, tools,
};
use channel::Channel;
use futures_util::{
    FutureExt,
    stream::{FuturesUnordered, StreamExt},
};
use std::collections::BTreeMap;
use std::time::Instant;
use std::{rc::Rc, sync::Arc};
use tokio::sync::{mpsc, watch};
use tracing::{debug, error, info};

pub type Message = message::Message<Arc<signal::stream::StreamBlock>>;
pub type Fields = message::Fields<Arc<signal::stream::StreamBlock>>;
pub type Field = message::Field<Arc<signal::stream::StreamBlock>>;
pub type Volumes = Arc<BTreeMap<String, Arc<volume::Volume>>>;

pub struct Runtime {
    pub(crate) config: Settings,
    channels: BTreeMap<String, ChannelHandle>,
    pub(crate) published_channels: Registry,
    stream_slots: signal_graph::Slots,
    pub(crate) call_notifications: executor::hooks::Queue,
    pub(crate) tool_instances: tools::Instances,
}

impl Runtime {
    pub fn new(config: Settings) -> Self {
        let builder::Channels {
            channels,
            published_channels,
            stream_slots,
        } = builder::channels(&config);
        Self {
            tool_instances: tools::Instances::new(&config.tools),
            config,
            channels,
            published_channels,
            stream_slots,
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

    pub fn settings(&self) -> &Settings {
        &self.config
    }

    pub fn stream_slots(&self) -> signal_graph::Slots {
        self.stream_slots.clone()
    }
}

pub struct PreparedRuntime {
    processors: BTreeMap<String, signal_processor::SignalProcessor>,
    pub(crate) runtime: Runtime,
    pub(crate) resources: bindings::Resources,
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

    /// Run a finite workload to completion or until cancelled.
    pub async fn run(self, stop: watch::Receiver<bool>) -> Result<()> {
        self.drive(stop, None).await
    }

    pub fn controlled(
        self,
        stop: watch::Receiver<bool>,
    ) -> (Controller, impl Future<Output = Result<()>>) {
        let (tx, rx) = mpsc::channel(16);
        (Controller(tx), self.drive(stop, Some(rx)))
    }

    async fn drive(
        self,
        mut stop: watch::Receiver<bool>,
        commands: Option<mpsc::Receiver<control::AddGroup>>,
    ) -> Result<()> {
        let tools = self.runtime.config.tools.clone();
        // Both controller loss and worker failure must wake the same JS waiters.
        let (shutdown, signal) = watch::channel(false);
        let mut run = Box::pin(self.run_inner(signal, &shutdown, commands));
        let result = tokio::select! {
            biased;
            changed = stop.wait_for(|v| *v) => {
                let controller = changed.map(drop).map_err(|source| crate::Error::StopDisconnected(Box::new(source)));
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
        mut commands: Option<mpsc::Receiver<control::AddGroup>>,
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
        let mut scheduler = Scheduler::new(config.groups.values(), Instant::now());
        let mut initial = Vec::new();
        if resources.agents.persists_records() {
            initial = scheduler.poll(Instant::now());
            for instance in &initial {
                crate::agents::track(
                    &resources.agents,
                    &config.groups[&instance.group_id],
                    instance.id,
                );
            }
            let caller = |subject: &str| crate::agents::caller(config, &initial, subject);
            resources.agents.restore_records(&caller)?;
            resources.agents.restore_database_queue(&caller).await?;
            resources.agents.save_restored_agents().await?;
            resources.agents.clean_artifacts(None).await;
        }

        let (pool, mut registry_queue) = pool::Pool::start(&runtime, &resources)?;
        let mut pool = Rc::new(pool);
        let mut groups: BTreeMap<_, _> = std::mem::take(&mut runtime.config.groups)
            .into_iter()
            .map(|(id, group)| (id, Rc::new(group)))
            .collect();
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
        let mut active = FuturesUnordered::new();
        let (notifications, worker) = executor::hooks::queue();
        let call_worker = runtime.observe_calls(notices, &resources, stop.clone());
        let worker = async move {
            tokio::join!(worker, call_worker);
        };
        tokio::pin!(worker);
        // A beforeStart hook may synchronously request a durable agent or context.
        let started = {
            let startup = runtime.start_agents(&resources, &stop);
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
        let mut idle = false;
        let mut worker_done = false;
        let stopping = loop {
            if *stop.borrow() {
                break true;
            }
            let launches = scheduler.poll(Instant::now());
            for instance in &launches {
                crate::agents::track(&resources.agents, &groups[&instance.group_id], instance.id);
            }
            for instance in initial.drain(..).chain(launches) {
                let group = groups[&instance.group_id].clone();
                let stop = stop.clone();
                let mut resources = resources.clone();
                resources.execution = execution::ExecutionContext::root(
                    config.access.instance(&group.id, instance.id),
                );
                let metrics = config.metrics.instances.get(&group.id);
                let notifications = notifications.clone();
                let pool = pool.clone();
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
                            &group,
                            instance.id,
                            resources.execution.clone(),
                            stop.clone(),
                            calls,
                            observe.then(|| after_ready.boxed_local()),
                        )
                        .await
                    }
                    .await
                    .map_err(|source| {
                        crate::Error::Instance(
                            {
                                format!(
                                    "instance {:?} in group '{}' ({})",
                                    instance.id,
                                    group.id,
                                    group.module.entrypoint.display()
                                )
                            },
                            Box::new(source),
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
            let finished = active.is_empty() && deadline.is_none();
            let quiet = finished
                && config.agents.is_empty()
                && config.http_servers.is_empty()
                && pipes.is_empty()
                && graphs.as_ref().is_none_or(|rx| *rx.borrow() == 0);
            if commands.is_none() && (quiet || (finished && failure.is_some())) {
                break false;
            }
            if quiet && !idle {
                info!("Runtime idle");
            }
            idle = quiet;
            tokio::select! {
                command = async { commands.as_mut().unwrap().recv().await }, if commands.is_some() => {
                    let Some(command) = command else {
                        commands = None;
                        continue;
                    };
                    let group = match command.resolve(config, &groups) {
                        Ok(group) => group,
                        Err(err) => {
                            let _ = command.reply.send(Err(err));
                            continue;
                        }
                    };
                    if pool.is_empty() {
                        let workers = Rc::get_mut(&mut pool).expect("no launches before pool startup");
                        if let Err(err) = workers.start_workers(&runtime, &resources, group.scale.max) {
                            failure = Some(err);
                            break true;
                        }
                        closed = pool.closed_workers();
                    }
                    scheduler.add(&group, Instant::now());
                    groups.insert(group.id.clone(), Rc::new(group));
                    let _ = command.reply.send(Ok(()));
                }
                Some(worker) = closed.next() => {
                    failure = Some(crate::Error::WorkerLost(worker));
                    break true;
                }
                () = async { registry_queue.as_mut().unwrap().step().await }, if registry_queue.is_some() => {}
                result = &mut disposals => {
                    disposal_failed = true;
                    failure = Some(result.err().map(crate::Error::from).unwrap_or(crate::Error::Disposals));
                    break true;
                }
                () = &mut agents => {
                    failure = Some(crate::Error::Scheduler);
                    break true;
                }
                () = &mut worker => {
                    worker_done = true;
                    failure = Some(crate::Error::Notification);
                    break true;
                }
                changed = async { graphs.as_mut().unwrap().changed().await }, if graphs.is_some() => {
                    if let Err(err) = changed.map_err(|source| crate::Error::GraphControl(Box::new(source))) {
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
                    if *stop.borrow() || result.as_ref().is_err_and(|e| e.worker_lost()) {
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
                            if !retry && commands.is_none() { failure = Some(err); }
                        }
                    }
                }
            }
        };
        drop(commands);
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
            failure.get_or_insert(error.into());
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
        if !worker_done && !stopping {
            worker.await;
        } else if !worker_done
            && tokio::time::timeout(std::time::Duration::from_secs(5), worker)
                .await
                .is_err()
        {
            tracing::warn!("agent cleanup hooks timed out");
        }
        let joined = Rc::get_mut(&mut pool).expect("all launches drained").join();
        failure.map_or(joined, Err)
    }
}
