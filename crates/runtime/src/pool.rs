#[cfg(all(test, target_os = "linux"))]
pub(crate) mod benchmark;
#[cfg(test)]
mod channels;
mod load;

use self::load::{Load, Ticket};
use crate::Result;
use crate::{
    Runtime,
    agents::{
        Agent,
        requests::{Client, Queue},
    },
    bindings::{ChannelAccess, Registry, Resources, Shared},
    execution::ExecutionContext,
    executor::{Executor, JsContextRegistry},
    instance::{InstanceGroup, InstanceId},
    models::LoadedModel,
    module::{Capability, JsOptions, Module},
    scheduler::ExitReason,
};
use futures_util::{StreamExt, stream::FuturesUnordered};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, hash_map::Entry},
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::Instant,
};
use tokio::sync::{mpsc, oneshot, watch};

struct Assignment<'a> {
    pool: &'a Pool,
    id: InstanceId,
    execution: ExecutionContext,
}

impl Drop for Assignment<'_> {
    fn drop(&mut self) {
        self.pool.routes.borrow_mut().remove(&self.id);
        // Dropping the caller must also wake an instance suspended on its worker.
        self.execution.cancel();
    }
}

type Resume = oneshot::Sender<Result<Option<crate::tools::Inbox>>>;

struct Launch {
    module: Arc<Module>,
    js: JsOptions,
    vars: toml::Table,
    access: ChannelAccess,
    execution: ExecutionContext,
    stop: watch::Receiver<bool>,
    ready: Option<oneshot::Sender<Resume>>,
    tools: Option<crate::tools::worker::Client>,
    reply: oneshot::Sender<Result<ExitReason>>,
}

#[derive(Clone)]
struct AgentClient {
    client: Client,
    agents: Arc<std::collections::BTreeMap<String, Arc<Agent>>>,
    tools: Arc<agent::tools::Registry>,
}

struct Worker {
    queue: mpsc::Sender<(Ticket, Launch)>,
    load: Arc<Mutex<Load>>,
}

impl Worker {
    fn new(queue: mpsc::Sender<(Ticket, Launch)>) -> Self {
        Self {
            queue,
            load: Arc::new(Mutex::new(Load::new())),
        }
    }
}

pub(crate) struct Pool {
    channels: Registry,
    tools: crate::tools::Instances,
    client: Option<AgentClient>,
    workers: Vec<Worker>,
    threads: Vec<thread::JoinHandle<()>>,
    routes: RefCell<HashMap<InstanceId, usize>>,
    next: Cell<usize>,
}

impl Pool {
    pub fn start<'a>(
        runtime: &Runtime,
        resources: &'a Resources,
    ) -> Result<(Self, Option<Queue<'a>>)> {
        let config = &runtime.config;
        // A chat model also enables Agent.builder() without configured agents.
        let has_agents = !config.agents.is_empty()
            || resources
                .shared
                .models
                .values()
                .any(|m| matches!(m.as_ref(), LoadedModel::Chat { .. }));
        // Hooks, module tools and HTTP handlers may be the only users of the registry.
        let local = has_agents && resources.agents.system_database.is_some();
        // A registered module can acquire its first group after startup.
        let needs_registry = local
            || (has_agents
                && config
                    .modules
                    .values()
                    .any(|m| m.js.enabled(Capability::Agent)));
        let capacity = config
            .groups
            .values()
            .fold(0usize, |n, group| n.saturating_add(group.scale.max));
        let (client, queue) = if needs_registry {
            let (client, queue) = Queue::new(&resources.agents);
            if local {
                resources
                    .agents
                    .local_client
                    .set(client.clone())
                    .map_err(|_| crate::Error::RegistryStarted)?;
            }
            (
                Some(AgentClient {
                    client,
                    agents: resources.agents.agents.clone(),
                    tools: resources.agents.tools.clone(),
                }),
                Some(queue),
            )
        } else {
            (None, None)
        };
        let mut pool = Self {
            channels: runtime.published_channels.clone(),
            tools: runtime.tool_instances.clone(),
            client,
            workers: Vec::new(),
            threads: Vec::new(),
            routes: RefCell::default(),
            next: Cell::new(0),
        };
        pool.start_workers(runtime, resources, capacity)?;
        Ok((pool, queue))
    }

    pub fn is_empty(&self) -> bool {
        self.workers.is_empty()
    }

    pub fn start_workers(
        &mut self,
        runtime: &Runtime,
        resources: &Resources,
        capacity: usize,
    ) -> Result<()> {
        let config = &runtime.config;
        let count = if capacity == 0 {
            0
        } else {
            config.instance_threads.map_or_else(
                || {
                    thread::available_parallelism()
                        .map_or(1, |n| n.get())
                        .min(capacity)
                },
                |n| n.get() as usize,
            )
        };
        for index in 0..count {
            let (tx, rx) = mpsc::channel(64);
            let (ready, started) = std::sync::mpsc::sync_channel(1);
            let root = config.module_dir.clone();
            let shared = resources.shared.clone();
            let client = self.client.clone();
            let handle = tokio::runtime::Handle::current();
            let worker = thread::Builder::new()
                .name(format!("spore-js-{index}"))
                .spawn(move || {
                    handle.block_on(async move {
                        let contexts = JsContextRegistry::default();
                        let _ = ready.send(());
                        collect_when_idle(serve(root, shared, contexts, client, rx)).await;
                    });
                })
                .map_err(|source| {
                    crate::Error::WorkerStart(format!("start JS worker {index}"), Box::new(source))
                })?;
            self.threads.push(worker);
            self.workers.push(Worker::new(tx));
            started
                .recv()
                .map_err(|source| crate::Error::WorkerStartup(Box::new(source)))?;
        }
        Ok(())
    }

    pub fn closed_workers(&self) -> impl futures_util::Stream<Item = usize> + Unpin + use<> {
        self.workers
            .iter()
            .enumerate()
            .map(|(index, worker)| {
                let queue = worker.queue.clone();
                async move {
                    queue.closed().await;
                    index
                }
            })
            .collect::<FuturesUnordered<_>>()
    }

    fn place(&self, now: Instant) -> (usize, Ticket) {
        let start = self.next.get();
        let count = self.workers.len();
        let index = (start..count)
            .chain(0..start)
            .filter(|&i| !self.workers[i].queue.is_closed())
            .min_by_key(|&i| self.workers[i].load.lock().unwrap().score(now))
            .unwrap_or(start);
        self.next.set((index + 1) % count);
        (index, Ticket::new(&self.workers[index].load, now))
    }

    pub async fn run(
        &self,
        group: &InstanceGroup,
        id: InstanceId,
        execution: ExecutionContext,
        stop: watch::Receiver<bool>,
        calls: Option<crate::tools::Calls>,
        after_ready: Option<futures_util::future::LocalBoxFuture<'_, Result<()>>>,
    ) -> Result<ExitReason> {
        if *stop.borrow() || execution.is_stopped() {
            return Ok(ExitReason::Stopped);
        }
        let (index, ticket) = match self.routes.borrow_mut().entry(id) {
            Entry::Occupied(_) => {
                return Err(crate::Error::WorkerAssigned(format!(
                    "instance {id:?} already assigned"
                )));
            }
            Entry::Vacant(slot) => {
                let (index, ticket) = self.place(Instant::now());
                slot.insert(index);
                (index, ticket)
            }
        };
        let assignment = Assignment {
            pool: self,
            id,
            execution: execution.child(None),
        };
        let worker = &self.workers[index];
        let permit = tokio::select! {
            biased;
            () = crate::executor::stopped(Some(stop.clone())) => return Ok(ExitReason::Stopped),
            slot = execution.run(worker.queue.reserve()) => match slot {
                Err(_) => return Ok(ExitReason::Stopped),
                Ok(slot) => slot.map_err(|_| crate::Error::WorkerLost(index))?,
            },
        };
        let (reply, mut result) = oneshot::channel();
        let (tools, service) = calls.map(crate::tools::worker::Client::new).unzip();
        // Publish the endpoint only after loading and the readiness hook succeed.
        let (ready, observer) = if after_ready.is_some() || self.tools.serves(&group.id) {
            let (ready, wait) = oneshot::channel::<Resume>();
            (Some(ready), Some((wait, stop.clone())))
        } else {
            (None, None)
        };
        permit.send((
            ticket,
            Launch {
                module: group.module.clone(),
                js: group.js.clone(),
                vars: group.vars.clone(),
                access: ChannelAccess {
                    id,
                    channels: self.channels.clone(),
                },
                execution: assignment.execution.clone(),
                stop,
                ready,
                tools,
                reply,
            },
        ));
        if let Some((wait, stop)) = observer
            && let Ok(resume) = wait.await
        {
            let outcome = match after_ready {
                Some(hook) => execution.run(hook).await,
                None => Ok(Ok(())),
            };
            if let Ok(result) = outcome
                && !*stop.borrow()
                && !execution.is_stopped()
            {
                let _ = resume.send(result.map(|()| self.tools.listen(&group.id, id)));
            }
        }
        // After admission, wait for the worker to finish cleanup before reporting exit.
        let outcome = if let Some(service) = service {
            tokio::select! {
                biased;
                outcome = &mut result => outcome,
                _ = assignment.execution.run(service) => result.await,
            }
        } else {
            result.await
        };
        outcome.map_err(|_| crate::Error::WorkerLost(index))?
    }

    pub fn join(&mut self) -> Result<()> {
        self.workers.clear();
        let mut result = Ok(());
        for (index, thread) in self.threads.drain(..).enumerate() {
            if thread.join().is_err() {
                tracing::error!(index, "JS worker panicked");
                result = Err(crate::Error::WorkerLost(index));
            }
        }
        result
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        let _ = self.join();
    }
}

// Boa collects only on the owning thread. Native buffers can outlive the last
// JS reference while every remaining instance is waiting for input.
async fn collect_when_idle(work: impl Future<Output = ()>) {
    use std::{task::Poll, time::Duration};
    use tokio::time::{Instant, sleep};

    const IDLE: Duration = Duration::from_millis(100);
    tokio::pin!(work);
    let idle = sleep(IDLE);
    tokio::pin!(idle);
    let mut armed = false;
    std::future::poll_fn(|cx| {
        if work.as_mut().poll(cx).is_ready() {
            return Poll::Ready(());
        }
        if armed && idle.as_mut().poll(cx).is_ready() {
            boa_gc::force_collect();
            armed = false;
        } else {
            idle.as_mut().reset(Instant::now() + IDLE);
            let _ = idle.as_mut().poll(cx);
            armed = true;
        }
        Poll::Pending
    })
    .await
}

async fn serve(
    root: PathBuf,
    shared: Shared,
    contexts: JsContextRegistry,
    client: Option<AgentClient>,
    mut rx: mpsc::Receiver<(Ticket, Launch)>,
) {
    let mut active = FuturesUnordered::new();
    loop {
        tokio::select! {
            launch = rx.recv() => {
                let Some((ticket, launch)) = launch else { return };
                active.push(ticket.run(execute(&root, &shared, &contexts, client.as_ref(), launch)));
            }
            Some(()) = active.next(), if !active.is_empty() => {}
        }
    }
}

async fn execute(
    root: &std::path::Path,
    shared: &Shared,
    contexts: &JsContextRegistry,
    client: Option<&AgentClient>,
    launch: Launch,
) {
    let Launch {
        module,
        js,
        vars,
        access,
        execution,
        stop,
        ready,
        tools,
        reply,
    } = launch;
    let result = if *stop.borrow() || execution.is_stopped() || reply.is_closed() {
        Ok(ExitReason::Stopped)
    } else {
        let client = client.filter(|_| js.enabled(Capability::Agent));
        let mut resources = Resources {
            shared: shared.clone(),
            contexts: contexts.clone(),
            execution,
            agents: Default::default(),
        };
        if let Some(client) = client {
            resources.agents.agents = client.agents.clone();
            resources.agents.tools = client.tools.clone();
        }
        let owner = resources.execution.clone();
        let load = Executor::for_module(root, &module, &js, &vars, stop.clone(), access, resources);
        let loaded = tokio::select! {
            biased;
            () = crate::executor::stopped(Some(stop)) => None,
            result = owner.run(load) => result.ok(),
        };
        match loaded {
            None => Ok(ExitReason::Stopped),
            Some(Ok(mut executor)) => {
                if let Some(tools) = tools {
                    executor.install_tools(tools);
                }
                let decision = if let Some(ready) = ready {
                    let (resume, wait) = oneshot::channel();
                    let _ = ready.send(resume);
                    wait.await.ok()
                } else {
                    Some(Ok(None))
                };
                match decision {
                    Some(Ok(inbox)) => {
                        executor
                            .run_worker(client.map(|c| c.client.clone()), inbox)
                            .await
                    }
                    Some(Err(error)) => Err(error),
                    None => Ok(ExitReason::Stopped),
                }
            }
            Some(Err(error)) => Err(error),
        }
    };
    let _ = reply.send(result);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{Builder, Target};
    use anyhow::Result;
    use std::time::Duration;

    fn project(dir: &std::path::Path, threads: usize) -> Result<crate::Settings> {
        let mut config = crate::Settings::fixture(dir, threads)?;
        config.module("worker", "worker.js", Default::default());
        config.group("workers", "worker", Default::default())?.scale =
            crate::instance::Scale { min: 70, max: 70 };
        config.channel("ready", 0);
        config.channel("wait", 0);
        Ok(config)
    }

    fn tool(
        config: &mut crate::Settings,
        id: &str,
        handler: &str,
        target: Target,
        timeout: Duration,
    ) -> Result<()> {
        let schema = serde_json::from_str(include_str!("../tests/fixtures/schemas/object.json"))?;
        let tool = Builder {
            target,
            handler: handler.into(),
            input: Some(agent::tools::Input::new(id, schema, None)?),
            context: Default::default(),
            annotations: Default::default(),
            require_approval: false,
            hooks: Default::default(),
            timeout,
            max_concurrent: 4,
        }
        .build(id)?;
        Arc::get_mut(&mut config.tools)
            .unwrap()
            .insert(id.into(), Arc::new(tool));
        Ok(())
    }

    #[test]
    fn queued_source_io_releases_worker_and_observes_cancellation() -> Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()?
            .block_on(async {
                let dir = tempfile::tempdir()?;
                std::fs::write(dir.path().join("dep.js"), "")?;
                let config = project(dir.path(), 0)?;
                let group = &config.groups["workers"];
                let shared = Shared::default();
                let contexts = JsContextRegistry::default();
                let access = || ChannelAccess {
                    id: InstanceId::next(),
                    channels: Default::default(),
                };
                for import in [false, true] {
                    let (shutdown, stop) = watch::channel(false);
                    let owner = ExecutionContext::default();
                    let entry = dir.path().join("worker.js");
                    std::fs::write(&entry, "await Promise.resolve();")?;
                    let peer = Executor::new(
                        dir.path(),
                        group,
                        stop.clone(),
                        access(),
                        Resources::default(),
                    )
                    .await?;
                    std::fs::write(entry, r#"import "./dep";"#)?;
                    let (reply, result) = oneshot::channel();
                    let (ready, wait) = oneshot::channel();
                    let launch = Launch {
                        module: group.module.clone(),
                        js: group.js.clone(),
                        vars: group.vars.clone(),
                        access: access(),
                        execution: owner.clone(),
                        stop,
                        ready: import.then_some(ready),
                        tools: None,
                        reply,
                    };
                    let mut work = Box::pin(execute(dir.path(), &shared, &contexts, None, launch));
                    let resume = if import {
                        Some(tokio::select! {
                            ready = wait => ready?,
                            () = &mut work => panic!("worker exited before ready"),
                        })
                    } else {
                        None
                    };
                    let (release, held) = std::sync::mpsc::channel();
                    let blocker = tokio::task::spawn_blocking(move || {
                        held.recv_timeout(Duration::from_secs(5))
                    });
                    if let Some(resume) = resume {
                        resume.send(Ok(None)).unwrap();
                    }
                    assert!(futures_util::poll!(&mut work).is_pending());
                    assert_eq!(peer.run_worker(None, None).await?, ExitReason::Completed);
                    if import {
                        shutdown.send(true)?;
                    } else {
                        owner.cancel();
                    }
                    tokio::time::timeout(Duration::from_secs(1), work).await?;
                    assert_eq!(result.await??, ExitReason::Stopped);
                    release.send(())?;
                    blocker.await??;
                }
                Ok(())
            })
    }

    fn single_slot(config: &crate::Settings) -> (Pool, mpsc::Receiver<(Ticket, Launch)>) {
        // Hold the only queue slot without relying on OS thread scheduling.
        let (tx, rx) = mpsc::channel(1);
        let pool = Pool {
            tools: crate::tools::Instances::new(&config.tools),
            channels: Default::default(),
            client: None,
            workers: vec![Worker::new(tx)],
            threads: vec![],
            routes: RefCell::default(),
            next: Cell::new(0),
        };
        (pool, rx)
    }

    #[tokio::test]
    async fn losing_worker_releases_running_queued_and_waiting_assignments() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let config = project(dir.path(), 0)?;
        let (mut pool, mut rx) = single_slot(&config);
        let (_shutdown, stop) = watch::channel(false);
        let start = || async {
            let mut work = Box::pin(pool.run(
                &config.groups["workers"],
                InstanceId::next(),
                ExecutionContext::default(),
                stop.clone(),
                None,
                None,
            ));
            assert!(futures_util::poll!(&mut work).is_pending());
            work
        };
        let running = start().await;
        let launch = rx.try_recv()?;
        let queued = start().await;
        let waiting = start().await;
        assert_eq!(pool.routes.borrow().len(), 3);
        assert_eq!(rx.len(), 1);
        let mut closed = pool.closed_workers();
        assert!(futures_util::poll!(closed.next()).is_pending());
        let thread = thread::spawn(move || {
            let _owned = (rx, launch);
            panic!("simulated worker failure");
        });
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), closed.next())
                .await?
                .unwrap(),
            0
        );
        drop(closed);
        for work in [running, queued, waiting] {
            let error = tokio::time::timeout(Duration::from_secs(1), work)
                .await?
                .unwrap_err();
            assert!(error.worker_lost());
        }
        assert!(pool.routes.borrow().is_empty());
        assert_eq!(
            pool.workers[0].load.lock().unwrap().score(Instant::now()),
            0
        );
        pool.threads.push(thread);
        assert!(pool.join().unwrap_err().worker_lost());
        Ok(())
    }

    #[tokio::test]
    async fn cancellation_before_during_and_after_queue_admission() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let config = project(dir.path(), 0)?;
        let group = &config.groups["workers"];
        let (pool, mut rx) = single_slot(&config);

        let (shutdown, stop) = watch::channel(false);
        let owner = ExecutionContext::default();
        let aborted = owner.child(None);
        aborted.cancel();
        assert_eq!(
            pool.run(group, InstanceId::next(), aborted, stop.clone(), None, None)
                .await?,
            ExitReason::Stopped
        );
        assert!(rx.is_empty());

        let queued = owner.child(None);
        let id = InstanceId::next();
        let mut first = Box::pin(pool.run(group, id, queued.clone(), stop.clone(), None, None));
        assert!(futures_util::poll!(&mut first).is_pending());
        assert_eq!(rx.len(), 1);
        assert_eq!(pool.routes.borrow()[&id], 0);
        let duplicate = pool
            .run(group, id, owner.clone(), stop.clone(), None, None)
            .await
            .unwrap_err();
        assert!(duplicate.to_string().contains("already assigned"));
        for shutdown_only in [false, true] {
            let waiting = owner.child(None);
            let mut work = Box::pin(pool.run(
                group,
                InstanceId::next(),
                waiting.clone(),
                stop.clone(),
                None,
                None,
            ));
            assert!(futures_util::poll!(&mut work).is_pending());
            assert_eq!(pool.routes.borrow().len(), 2);
            if shutdown_only {
                shutdown.send(true)?;
            } else {
                waiting.cancel();
            }
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(1), work).await??,
                ExitReason::Stopped
            );
            assert_eq!(*pool.routes.borrow(), HashMap::from([(id, 0)]));
            assert_eq!(rx.len(), 1);
        }
        shutdown.send(false)?;
        queued.cancel();
        // The module file deliberately does not exist. A canceled launch must skip loading it.
        execute(
            dir.path(),
            &Shared::default(),
            &Default::default(),
            None,
            rx.try_recv()?.1,
        )
        .await;
        assert_eq!(first.await?, ExitReason::Stopped);
        assert!(pool.routes.borrow().is_empty());
        assert!(!owner.is_stopped());
        assert!(rx.is_empty());

        let mut old = Box::pin(pool.run(
            group,
            InstanceId::next(),
            owner.clone(),
            stop.clone(),
            None,
            None,
        ));
        assert!(futures_util::poll!(&mut old).is_pending());
        let previous = rx.try_recv()?.1;
        drop(old);
        assert!(pool.routes.borrow().is_empty());
        assert!(previous.execution.is_stopped());
        let mut restarted = Box::pin(pool.run(group, InstanceId::next(), owner, stop, None, None));
        assert!(futures_util::poll!(&mut restarted).is_pending());
        let current = rx.try_recv()?.1;
        assert_ne!(previous.access.id, current.access.id);
        assert!(previous.reply.send(Ok(ExitReason::Failed)).is_err());
        assert!(futures_util::poll!(&mut restarted).is_pending());
        current.reply.send(Ok(ExitReason::Completed)).unwrap();
        assert_eq!(restarted.await?, ExitReason::Completed);
        assert!(pool.routes.borrow().is_empty());
        assert_eq!(
            pool.workers[0].load.lock().unwrap().score(Instant::now()),
            0
        );
        Ok(())
    }

    #[tokio::test]
    async fn placement_counts_bursts_and_wakes_but_not_sleepers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let runtime = Runtime::new(project(dir.path(), 2)?);
        let (pool, _) = Pool::start(&runtime, &Resources::default())?;
        let now = Instant::now();
        let cold: Vec<_> = (0..70).map(|_| pool.place(now)).collect();
        for (i, (worker, _)) in cold.iter().enumerate() {
            assert_eq!(*worker, i % 2);
        }
        drop(cold);

        let mut tasks = Vec::new();
        let mut signals = Vec::new();
        for i in 0..140 {
            let worker = usize::from(i >= 40);
            let ticket = Ticket::new(&pool.workers[worker].load, Instant::now());
            let (send, wait) = oneshot::channel::<()>();
            let mut task = Box::pin(ticket.run(async move { wait.await.unwrap() }));
            assert!(futures_util::poll!(&mut task).is_pending());
            tasks.push(task);
            signals.push(send);
        }
        for send in signals.drain(..40) {
            send.send(()).unwrap();
        }
        let now = Instant::now() + Duration::from_secs(1);
        let burst: Vec<_> = (0..20).map(|_| pool.place(now)).collect();
        let mut balanced = [40, 0];
        let mut round_robin = balanced;
        for (i, (worker, _)) in burst.iter().enumerate() {
            balanced[*worker] += 1;
            round_robin[i % 2] += 1;
        }
        assert_eq!(round_robin, [50, 10]);
        assert_eq!(balanced, [40, 20]);
        drop(burst);
        drop(tasks);
        assert!(
            pool.workers
                .iter()
                .all(|w| w.load.lock().unwrap().score(now) == 0)
        );
        Ok(())
    }

    #[tokio::test]
    async fn exiting_caller_drops_pending_module_call() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("worker.js"),
            r#"
            Tool.get("hold").call({});
            await Channel.get("ready").recv();
        "#,
        )?;
        std::fs::write(
            dir.path().join("tool.js"),
            r#"
            export async function hold() {
                await Channel.get("wait").recv();
                return true;
            }
        "#,
        )?;
        let mut config = project(dir.path(), 1)?;
        config.module("handler", "tool.js", Default::default());
        let handler = config.modules["handler"].clone();
        let js = handler
            .js
            .handler(Some([Capability::Channel].into()), Default::default())?;
        tool(
            &mut config,
            "hold",
            "hold",
            Target::Module(handler, js),
            Duration::from_secs(30),
        )?;
        config
            .instance_tools
            .insert("workers".into(), Arc::new(["hold".into()].into()));
        let runtime = Runtime::new(config);
        let resources = Resources::default();
        let (pool, _) = Pool::start(&runtime, &resources)?;
        let group = &runtime.config.groups["workers"];
        let (_shutdown, stop) = watch::channel(false);
        let mut monitor = stop.clone();
        let ready = runtime.channel("ready").unwrap();
        let wait = runtime.channel("wait").unwrap();
        let calls = runtime.tool_calls(
            crate::tools::Selection::Instance(runtime.config.instance_tools["workers"].clone()),
            &resources,
            &stop,
        );
        let run = pool.run(
            group,
            group.new_instance().id,
            ExecutionContext::default(),
            stop,
            Some(calls),
            None,
        );
        let exit = async {
            assert!(wait.wait_writable(&mut monitor).await);
            assert!(ready.wait_writable(&mut monitor).await);
            assert!(ready.try_send(crate::Message::default()).is_ok());
        };
        let (result, ()) =
            tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(run, exit) }).await?;
        assert_eq!(result?, ExitReason::Completed);
        assert!(wait.try_send(crate::Message::default()).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn live_tool_stays_with_its_owner_when_new_placements_move() -> Result<()> {
        use crate::tools::Selection;
        use serde_json::json;

        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("worker.js"),
            r#"
            let count = 0;
            export function add({amount}) {
                count += amount;
                return {count, owner: Access.current().executor.id};
            }
            await Channel.get("wait").recv();
        "#,
        )?;
        let mut config = project(dir.path(), 2)?;
        config.groups.get_mut("workers").unwrap().scale = Default::default();
        for (id, timeout) in [
            ("add", Duration::from_secs(30)),
            ("short", Duration::from_millis(1)),
        ] {
            tool(
                &mut config,
                id,
                "add",
                Target::Instance("workers".into()),
                timeout,
            )?;
        }
        let runtime = Runtime::new(config);
        let resources = Resources::default();
        let (pool, _) = Pool::start(&runtime, &resources)?;
        let group = &runtime.config.groups["workers"];
        let id = group.new_instance().id;
        let owner = ExecutionContext::root(runtime.config.access.instance("workers", id));
        let (_shutdown, stop) = watch::channel(false);
        let wait = runtime.channel("wait").unwrap();
        let mut monitor = stop.clone();
        let calls = runtime.tool_calls(
            Selection::Instance(Arc::new(["add".into(), "short".into()].into())),
            &resources,
            &stop,
        );
        let (client, service) = crate::tools::worker::Client::new(calls.clone());
        let add = |amount| client.request("add".into(), Some(json!({"amount":amount})));
        let early = add(100);
        let check = async {
            assert_eq!(
                calls
                    .call("add", json!({"amount":100}), None)
                    .await
                    .err()
                    .unwrap()
                    .code,
                "TOOL_UNAVAILABLE"
            );
            Ok(())
        };
        let run = pool.run(group, id, owner, stop, None, Some(Box::pin(check)));
        let work = async {
            assert!(wait.wait_writable(&mut monitor).await);
            assert_eq!(pool.routes.borrow()[&id], 0);
            assert_eq!(early.await.unwrap_err().code, "TOOL_UNAVAILABLE");
            let expected = |count| json!({"count":count,"owner":format!("instance:{}", id.0)});
            let expired = client.request("short".into(), Some(json!({"amount":100})));
            tokio::time::sleep(Duration::from_millis(5)).await;
            assert_eq!(expired.await.unwrap_err().code, "TOOL_TIMEOUT");
            assert_eq!(add(2).await?, expected(2));
            let _queued = Ticket::new(&pool.workers[0].load, Instant::now());
            pool.next.set(0);
            assert_eq!(pool.place(Instant::now()).0, 1);
            assert_eq!(add(3).await?, expected(5));
            assert_eq!(pool.routes.borrow()[&id], 0);
            let stale = add(100);
            assert!(wait.try_send(crate::Message::default()).is_ok());
            Ok::<_, anyhow::Error>(stale)
        };
        let verify = async {
            let (result, stale) = tokio::join!(run, work);
            assert_eq!(result?, ExitReason::Completed);
            let _replacement = runtime
                .tool_instances
                .listen("workers", InstanceId::next())
                .unwrap();
            assert_eq!(stale?.await.unwrap_err().code, "TOOL_UNAVAILABLE");
            Ok(())
        };
        let caller = ExecutionContext::default();
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                result = verify => result,
                _ = caller.run(service) => panic!("tool client disconnected"),
            }
        })
        .await?
    }

    #[tokio::test]
    async fn busy_js_changes_new_placements_without_redirecting_cancellation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("worker.js"),
            "await Channel.get('wait').recv();",
        )?;
        std::fs::write(
            dir.path().join("busy.js"),
            r#"
            await Channel.get("ready").send(Message.builder().build());
            for (;;) await Promise.resolve();
        "#,
        )?;
        let mut config = project(dir.path(), 2)?;
        config.module("busy", "busy.js", Default::default());
        config.group("busy", "busy", Default::default())?;
        let runtime = Runtime::new(config);
        let (pool, _) = Pool::start(&runtime, &Resources::default())?;
        let (_shutdown, stop) = watch::channel(false);
        let mut monitor = stop.clone();
        let ready = runtime.channel("ready").unwrap();
        let wait = runtime.channel("wait").unwrap();
        let launch = |name: &str, owner| {
            let group = &runtime.config.groups[name];
            let id = group.new_instance().id;
            (
                id,
                Box::pin(pool.run(group, id, owner, stop.clone(), None, None)),
            )
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            let owner = ExecutionContext::default();
            let (busy_id, mut busy) = launch("busy", owner.clone());
            assert!(futures_util::poll!(&mut busy).is_pending());
            assert!(ready.wait_readable(&mut monitor).await);
            assert!(ready.try_recv()?.is_some());
            let (first_id, mut first) = launch("workers", ExecutionContext::default());
            assert!(futures_util::poll!(&mut first).is_pending());
            assert!(wait.wait_writable(&mut monitor).await);
            // Let the first reader's startup cost expire while the promise chain runs.
            tokio::time::sleep(Duration::from_millis(120)).await;
            assert_eq!(pool.next.get(), 0);
            let (second_id, mut second) = launch("workers", ExecutionContext::default());
            assert!(futures_util::poll!(&mut second).is_pending());
            assert_eq!(pool.routes.borrow()[&busy_id], 0);
            assert_eq!(pool.routes.borrow()[&first_id], 1);
            assert_eq!(pool.routes.borrow()[&second_id], 1);
            owner.cancel();
            assert_eq!(busy.await?, ExitReason::Stopped);
            for _ in 0..2 {
                assert!(wait.wait_writable(&mut monitor).await);
                assert!(wait.try_send(crate::Message::default()).is_ok());
            }
            assert_eq!(first.await?, ExitReason::Completed);
            assert_eq!(second.await?, ExitReason::Completed);
            assert!(pool.routes.borrow().is_empty());
            Ok::<_, anyhow::Error>(())
        })
        .await?
    }

    #[tokio::test]
    async fn scheduler_reassigns_after_load_readiness_and_js_errors() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut config = project(dir.path(), 2)?;
        config.groups.get_mut("workers").unwrap().scale.min = 1;
        let runtime = Runtime::new(config);
        let group = &runtime.config.groups["workers"];
        let (pool, _) = Pool::start(&runtime, &Resources::default())?;
        let mut now = std::time::Instant::now();
        let mut scheduler = crate::scheduler::Scheduler::new(runtime.config.groups.values(), now);
        let mut previous = None;
        for attempt in 0..4 {
            let mut launches = scheduler.poll(now);
            let id = launches.pop().unwrap().id;
            assert!(launches.is_empty());
            assert_ne!(previous.replace(id), Some(id));
            let source = match attempt {
                0 => "const broken = ;",
                1 => "throw Error('started before readiness');",
                2 => "throw Error('failed in JS');",
                _ => "await Promise.resolve();",
            };
            std::fs::write(dir.path().join("worker.js"), source)?;
            let (shutdown, stop) = watch::channel(false);
            let ready = async {
                assert_ne!(attempt, 0);
                if attempt == 1 {
                    // The initial load failed on worker 0. Worker 1 is still idle.
                    assert_eq!(pool.routes.borrow()[&id], 1);
                }
                if attempt == 1 {
                    return Err(crate::Error::HookStopped);
                }
                Ok(())
            };
            let result = tokio::time::timeout(
                Duration::from_secs(3),
                pool.run(
                    group,
                    id,
                    ExecutionContext::default(),
                    stop,
                    None,
                    Some(Box::pin(ready)),
                ),
            )
            .await?;
            assert!(shutdown.is_closed());
            assert!(pool.routes.borrow().is_empty());
            let reason = result.as_ref().copied().unwrap_or(ExitReason::Failed);
            assert!(!result.as_ref().is_err_and(|e| e.worker_lost()));
            match attempt {
                0 => assert!(result.is_err()),
                1 => assert!(matches!(result, Err(crate::Error::HookStopped))),
                2 => assert!(format!("{:#}", result.unwrap_err()).contains("failed in JS")),
                _ => assert_eq!(result?, ExitReason::Completed),
            }
            assert_eq!(scheduler.on_exit(id, reason, now), attempt < 3);
            assert!(!scheduler.on_exit(id, reason, now));
            assert!(scheduler.poll(now).is_empty());
            if attempt < 3 {
                now = scheduler.next_start().unwrap();
            }
        }
        assert!(scheduler.next_start().is_none());
        Ok(())
    }

    #[tokio::test]
    async fn cancellation_during_readiness_releases_the_worker_context() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("worker.js"),
            "throw Error('must not start');",
        )?;
        let runtime = Runtime::new(project(dir.path(), 1)?);
        let group = &runtime.config.groups["workers"];
        let (pool, _) = Pool::start(&runtime, &Resources::default())?;
        let (shutdown, stop) = watch::channel(false);
        let owner = ExecutionContext::default();
        let ready = async {
            owner.cancel();
            std::future::pending().await
        };
        let run = pool.run(
            group,
            InstanceId::next(),
            owner.clone(),
            stop,
            None,
            Some(Box::pin(ready)),
        );
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), run).await??,
            ExitReason::Stopped
        );
        assert!(shutdown.is_closed());
        assert!(pool.routes.borrow().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn dropped_launch_releases_pending_reader_before_restart() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("worker.js"),
            r#"await Channel.get("wait").recv();"#,
        )?;
        let runtime = Runtime::new(project(dir.path(), 1)?);
        let group = &runtime.config.groups["workers"];
        let (pool, _) = Pool::start(&runtime, &Resources::default())?;
        let channel = runtime.channel("wait").unwrap();
        let parent = ExecutionContext::default();
        let (_keep, mut monitor) = watch::channel(false);
        let launch = |stop| {
            Box::pin(pool.run(
                group,
                group.new_instance().id,
                parent.clone(),
                stop,
                None,
                None,
            ))
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            let (old, signal) = watch::channel(false);
            let mut first = launch(signal);
            assert!(futures_util::poll!(&mut first).is_pending());
            assert!(channel.wait_writable(&mut monitor).await);
            drop(first);
            old.closed().await;
            assert!(channel.try_send(crate::Message::default()).is_err());
            assert!(!parent.is_stopped());

            let (_stop, signal) = watch::channel(false);
            let mut next = launch(signal);
            assert!(futures_util::poll!(&mut next).is_pending());
            assert!(channel.wait_writable(&mut monitor).await);
            assert!(channel.try_send(crate::Message::default()).is_ok());
            assert_eq!(next.await?, ExitReason::Completed);
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn ready_promise_chain_allows_channel_timer_and_shutdown() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("worker.js"),
            r#"
            Channel.get("ready").send(Message.builder().build());
            for (let i=0; i<100000; ++i) await Promise.resolve();
            throw Error("peer did not run during the chain");
        "#,
        )?;
        std::fs::write(
            dir.path().join("peer.js"),
            r#"
            await Channel.get("ready").recv();
            const value = new Int32Array(new SharedArrayBuffer(4));
            if (await Atomics.waitAsync(value,0,0,2).value !== "timed-out")
                throw Error("timer did not fire");
        "#,
        )?;
        let mut config = project(dir.path(), 1)?;
        config.module("peer", "peer.js", Default::default());
        config.group("peer", "peer", Default::default())?;
        let runtime = Runtime::new(config);
        let (pool, _) = Pool::start(&runtime, &Resources::default())?;
        let (shutdown, stop) = watch::channel(false);
        let launch = |name: &str| {
            let group = &runtime.config.groups[name];
            pool.run(
                group,
                group.new_instance().id,
                ExecutionContext::default(),
                stop.clone(),
                None,
                None,
            )
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            let busy = launch("workers");
            tokio::pin!(busy);
            tokio::select! {
                early = &mut busy => anyhow::bail!("chain finished before peer: {early:?}"),
                result = launch("peer") => assert_eq!(result?,ExitReason::Completed),
            }
            shutdown.send(true)?;
            assert_eq!(busy.await?, ExitReason::Stopped);
            Ok::<_, anyhow::Error>(())
        })
        .await?
    }

    #[tokio::test]
    async fn parent_deadline_js_limit_and_shutdown_have_distinct_results() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("worker.js"),
            r#"await Channel.get("wait").recv();"#,
        )?;
        let mut config = project(dir.path(), 1)?;
        config.groups.get_mut("workers").unwrap().js =
            toml::from_str("limits.execution_timeout='250ms'")?;
        let runtime = Runtime::new(config);
        let group = &runtime.config.groups["workers"];
        let (pool, _) = Pool::start(&runtime, &Resources::default())?;
        let channel = runtime.channel("wait").unwrap();
        let launch =
            |scope, stop| pool.run(group, group.new_instance().id, scope, stop, None, None);
        let parent = ExecutionContext::default();
        let (shutdown, stop) = watch::channel(false);
        let earlier = parent.child(Some(
            tokio::time::Instant::now() + Duration::from_millis(50),
        ));
        let later = parent.child(Some(tokio::time::Instant::now() + Duration::from_secs(30)));
        let (expired, limited) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                launch(earlier.clone(), stop.clone()),
                launch(later, stop.clone())
            )
        })
        .await?;
        assert_eq!(expired?, ExitReason::Stopped);
        assert_eq!(
            limited.unwrap_err().spore().unwrap().code,
            "JS_EXECUTION_TIMEOUT"
        );
        assert!(channel.try_send(crate::Message::default()).is_err());
        assert_eq!(launch(earlier, stop.clone()).await?, ExitReason::Stopped);
        assert!(!parent.is_stopped());

        let mut monitor = stop.clone();
        let mut work = Box::pin(launch(parent, stop));
        assert!(futures_util::poll!(&mut work).is_pending());
        assert!(
            tokio::time::timeout(Duration::from_secs(3), channel.wait_writable(&mut monitor))
                .await?
        );
        shutdown.send(true)?;
        assert_eq!(work.await?, ExitReason::Stopped);
        assert!(channel.try_send(crate::Message::default()).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn groups_with_hooks_use_the_configured_pool() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("worker.js"), "export function ready() {}")?;
        for count in [1, 2, 4] {
            let mut config = project(dir.path(), count)?;
            config.instance_hooks.insert(
                "workers".into(),
                vec![agent::hooks::Hook {
                    point: agent::hooks::Point::AfterReady,
                    module: "worker".into(),
                    handler: "ready".into(),
                    background: false,
                    binding: "workers.after_ready".into(),
                }],
            );
            let runtime = Runtime::new(config);
            let resources = Resources::default();
            let references = Arc::strong_count(&resources.shared.models);
            let (pool, queue) = Pool::start(&runtime, &resources)?;
            assert!(queue.is_none());
            assert_eq!(pool.threads.len(), count);
            assert!(pool.threads.iter().all(|t| !t.is_finished()));
            drop(pool);
            assert_eq!(Arc::strong_count(&resources.shared.models), references);
        }
        Ok(())
    }

    #[tokio::test]
    async fn more_instances_than_queue_slots_can_wait_and_stop_together() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("worker.js"),
            r#"
            await Channel.get("ready").send(Message.builder().build());
            await Channel.get("wait").recv();
        "#,
        )?;
        let runtime = Runtime::new(project(dir.path(), 1)?);
        let ready = runtime.channel("ready").unwrap();
        let (stop, signal) = watch::channel(false);
        let owner = InstanceId::next();
        let monitor = async {
            for _ in 0..70 {
                match ready.recv(owner) {
                    channel::Operation::Ready(_) => {}
                    channel::Operation::Pending(wait) => {
                        wait.await?;
                    }
                    _ => anyhow::bail!("ready channel closed"),
                }
            }
            stop.send(true)?;
            Ok::<_, anyhow::Error>(())
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            tokio::try_join!(
                async {
                    runtime
                        .bind(Default::default(), &signal)
                        .await?
                        .run(signal)
                        .await
                        .map_err(anyhow::Error::from)
                },
                monitor
            )
        })
        .await??;
        Ok(())
    }
}
