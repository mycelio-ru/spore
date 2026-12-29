mod config;
pub use config::{AudioConfig, Config, Endpoint, GraphConfig, PcmFormat, SignalDeviceConfig};
mod device;
mod plan;
mod resource;
mod route;
mod slots;
use crate::Result;
use crate::processor::{PortBinding, SignalProcessor, Stream};
use crate::stream::{BlockPool, StreamBlock};
use channel::Channel;
use device::{Backend, Device, Transmit, sigmf, soapy};
use futures_util::{
    FutureExt, StreamExt,
    future::{BoxFuture, Shared},
    stream::FuturesUnordered,
};
use plan::Plan;
use resource::Resource;
use signal_processor_abi::*;
pub use slots::{Slot, Slots, StreamReader};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tokio::sync::{mpsc, oneshot, watch};

const BLOCK_FRAMES: usize = 4096;

type Outcome = Result<&'static str, Arc<crate::Error>>;
type Completion = watch::Receiver<Option<Outcome>>;
pub enum Action {
    Tune(f64),
    /// Notify before ReleasePtt to cut writes immediately. Drop the sender on owner exit.
    Ptt {
        graph: String,
        hz: f64,
        owner: watch::Receiver<()>,
    },
    ReleasePtt,
    StopAll,
    Start,
    Stop,
    Wait,
}
struct Request {
    id: String,
    action: Action,
    response: oneshot::Sender<Result<Option<Completion>>>,
}

#[derive(Clone, Default)]
pub struct Signals {
    processors: BTreeMap<String, SignalProcessor>,
    inputs: BTreeMap<String, (audio::Device, audio::PcmMode)>,
    outputs: BTreeMap<String, (audio::Device, audio::PcmMode)>,
    slots: Slots,
    graphs: BTreeSet<String>,
    devices: BTreeSet<String>,
    tx: Option<mpsc::UnboundedSender<Request>>,
    active: Option<watch::Receiver<usize>>,
    pool_waits: Option<watch::Receiver<usize>>,
}
impl Signals {
    pub fn new(
        config: Config<'_>,
        processors: BTreeMap<String, SignalProcessor>,
        slots: Slots,
        shutdown: watch::Receiver<bool>,
    ) -> Result<Self> {
        let mut resources: BTreeMap<_, _> = processors
            .iter()
            .map(|(id, processor)| {
                (
                    format!("signal-processor '{id}'"),
                    Resource::Processor(processor.clone()),
                )
            })
            .collect();
        for (id, device) in config.signal_devices {
            let key = format!("signal-device '{id}'");
            let backend = match device.backend.as_str() {
                "soapy" => soapy::Settings::new(&device.options).map(Backend::Radio),
                "sigmf" => {
                    sigmf::Settings::new(config.config_dir, &device.options).map(Backend::Sigmf)
                }
                _ => continue,
            }
            .map_err(|source| crate::Error::Device(key.clone(), Box::new(source)))?;
            resources.insert(key, Resource::Device(Device::new(backend)));
        }
        let mut devices = BTreeMap::new();
        let mut audio_ports = |settings: &BTreeMap<String, AudioConfig>,
                               kind: &str,
                               wrap: fn(audio::Device) -> Backend| {
            settings
                .iter()
                .map(|(id, config)| {
                    let device = devices
                        .entry(config.device.clone())
                        .or_insert_with(|| audio::Device::new(&config.device))
                        .clone();
                    resources.insert(
                        format!("{kind} '{id}'"),
                        Resource::Device(Device::new(wrap(device.clone()))),
                    );
                    let mode = audio::PcmMode {
                        format: match config.format {
                            Some(PcmFormat::S16) => audio::PcmFormat::S16,
                            _ => audio::PcmFormat::F32,
                        },
                        channels: config.channels.unwrap_or(1),
                        sample_rate_hz: config.sample_rate_hz.unwrap_or(48_000),
                    };
                    (id.clone(), (device, mode))
                })
                .collect()
        };
        let inputs = audio_ports(config.audio_inputs, "audio-input", Backend::AudioInput);
        let outputs = audio_ports(config.audio_outputs, "audio-output", Backend::AudioOutput);
        let plans = config
            .signal_graphs
            .iter()
            .map(|(id, g)| {
                Ok((
                    id.clone(),
                    Plan::new(&config, g, &resources, &slots).map_err(|source| {
                        crate::Error::Graph(format!("signal-graph '{id}'"), Box::new(source))
                    })?,
                ))
            })
            .collect::<Result<BTreeMap<_, _>>>()?;
        let mut service = Self {
            graphs: plans.keys().cloned().collect(),
            devices: config.signal_devices.keys().cloned().collect(),
            processors,
            inputs,
            outputs,
            slots,
            ..Default::default()
        };
        if !plans.is_empty() || !service.devices.is_empty() {
            let (tx, rx) = mpsc::unbounded_channel();
            let (count, active) = watch::channel(0);
            let (pool_waits, waits) = watch::channel(0);
            service.pool_waits = Some(waits);
            let driver = Driver {
                shutdown,
                pool_waits,
                plans,
                resources,
                slots: service.slots.clone(),
                runs: BTreeMap::new(),
                history: BTreeMap::new(),
                routers: BTreeMap::new(),
                watches: FuturesUnordered::new(),
                generation: 0,
                count,
            };
            tokio::spawn(driver.run(rx));
            service.tx = Some(tx);
            service.active = Some(active);
        }
        Ok(service)
    }

    pub fn audio_input(&self, id: &str) -> Option<&(audio::Device, audio::PcmMode)> {
        self.inputs.get(id)
    }

    pub fn audio_output(&self, id: &str) -> Option<&(audio::Device, audio::PcmMode)> {
        self.outputs.get(id)
    }

    pub fn has_device(&self, id: &str) -> bool {
        self.devices.contains(id)
    }

    pub fn has_graph(&self, id: &str) -> bool {
        self.graphs.contains(id)
    }

    pub fn processor(&self, id: &str) -> Option<&SignalProcessor> {
        self.processors.get(id)
    }

    pub fn published_slot(&self, id: &str) -> Option<&Slot> {
        self.slots.get(id).filter(|s| s.published)
    }

    pub fn active(&self) -> Option<watch::Receiver<usize>> {
        self.active.clone()
    }

    pub fn pool_waits(&self) -> Option<watch::Receiver<usize>> {
        self.pool_waits.clone()
    }

    pub fn command(
        &self,
        id: &str,
        action: Action,
    ) -> impl Future<Output = Result<Option<&'static str>>> + use<> {
        let (response, rx) = oneshot::channel();
        if let Some(tx) = &self.tx {
            let _ = tx.send(Request {
                id: id.into(),
                action,
                response,
            });
        }
        async move {
            let Some(mut done) = rx
                .await
                .map_err(|source| crate::Error::Controller(Box::new(source)))??
            else {
                return Ok(None);
            };
            let result = done
                .wait_for(Option::is_some)
                .await
                .map_err(|source| crate::Error::Completion(Box::new(source)))?
                .clone()
                .unwrap();
            result.map(Some).map_err(crate::Error::Worker)
        }
    }
    pub async fn stop_all(&self) {
        let _ = self.command("", Action::StopAll).await;
    }
}

struct Run {
    resume_rx: Option<String>,
    resources: Vec<String>,
    failures: Vec<Arc<crate::Error>>,
    generation: u64,
    streams: BTreeMap<String, Arc<Stream>>,
    stop: watch::Sender<bool>,
    monitor: Monitor,
    result: watch::Sender<Option<Outcome>>,
}
struct Driver {
    shutdown: watch::Receiver<bool>,
    pool_waits: watch::Sender<usize>,
    plans: BTreeMap<String, Plan>,
    routers: BTreeMap<String, route::Route>,
    resources: BTreeMap<String, Resource>,
    slots: Slots,
    runs: BTreeMap<String, Run>,
    history: BTreeMap<String, Completion>,
    watches: FuturesUnordered<BoxFuture<'static, (String, u64, Outcome)>>,
    generation: u64,
    count: watch::Sender<usize>,
}
type Monitor = Shared<BoxFuture<'static, Outcome>>;

impl Driver {
    async fn run(mut self, mut requests: mpsc::UnboundedReceiver<Request>) {
        loop {
            tokio::select! {
                biased;
                Some((id, generation, outcome)) = self.watches.next(), if !self.watches.is_empty() => {
                    if self.runs.get(&id).is_some_and(|r| r.generation == generation) {
                        if outcome.is_err() && self.plans[&id].transmitter.is_none() && self.detach_failed(&id).await {
                            continue;
                        }
                        let _ = self.finish(&id, outcome).await;
                    }
                }
                request = requests.recv() => {
                    let Some(request) = request else { break };
                    let id = request.id;
                    let kind = if matches!(request.action, Action::Tune(_) | Action::Ptt { .. } | Action::ReleasePtt) { "signal-device" } else { "signal-graph" };
                    let reply = match request.action {
                        Action::Tune(hz) => self.tune(&id, hz).map(|()| None),
                        Action::Ptt {graph, hz, owner} => self.press(&id, &graph, hz, owner).await.map(|()| None),
                        Action::ReleasePtt => self.release_ptt(&id).await.map(|()| None),
                        Action::StopAll => { self.stop_all().await; Ok(None) }
                        Action::Start => self.start(&id, None).await.map(|()| None),
                        Action::Stop => {
                            for run in self.runs.values_mut() {
                                if run.resume_rx.as_ref() == Some(&id) { run.resume_rx = None; }
                            }
                            self.finish(&id, Ok("stopped")).await.map(|()| None)
                        },
                        Action::Wait => self.history.get(&id).cloned().map(Some)
                            .ok_or_else(|| crate::Error::NoStart(format!("graph '{id}' has no successful start"))),
                    };
                    let _ = request.response.send(reply.map_err(|source| crate::Error::Request(format!("{kind} '{id}'"),Box::new(source))));
                }
            }
        }
        self.stop_all().await;
    }

    async fn stop_all(&mut self) {
        for run in self.runs.values_mut() {
            run.resume_rx = None;
        }
        // Cut TX before waiting on unrelated graph shutdown.
        for (id, run) in &self.runs {
            if let Some(tx) = &self.plans[id].transmitter {
                self.resources[tx].interrupt(SPORE_CANCELLED);
                run.stop.send_replace(true);
            }
        }
        while let Some(id) = self.runs.keys().next().cloned() {
            let _ = self.finish(&id, Ok("stopped")).await;
        }
    }

    fn tune(&mut self, id: &str, hz: f64) -> Result<()> {
        let key = format!("signal-device '{id}'");
        if !(hz.is_finite() && hz >= 0.) {
            return Err(crate::Error::Frequency);
        }
        if self.runs.values().any(|r| r.resources.contains(&key)) {
            return Err(crate::Error::Running);
        }
        let Some(Resource::Device(Device {
            backend: Backend::Radio(settings),
            ..
        })) = self.resources.get_mut(&key)
        else {
            return Err(crate::Error::FixedCenter);
        };
        settings.center = Some(hz);
        Ok(())
    }

    async fn press(
        &mut self,
        device: &str,
        graph: &str,
        hz: f64,
        owner: watch::Receiver<()>,
    ) -> Result<()> {
        let key = format!("signal-device '{device}'");
        let plan = self
            .plans
            .get(graph)
            .ok_or_else(|| crate::Error::UnknownGraphId(format!("unknown graph '{graph}'")))?;
        if plan.transmitter.as_ref() != Some(&key) {
            return Err(crate::Error::TxPort(format!(
                "graph '{graph}' has no TX port on this device"
            )));
        }
        if !(hz.is_finite() && hz > 0.) {
            return Err(crate::Error::TxFrequency);
        }
        if !matches!(owner.has_changed(), Ok(false)) {
            return Err(crate::Error::PttReleased);
        }
        let mut active = self.runs.iter().filter(|(_, r)| r.resources.contains(&key));
        let resume = if let Some((id, _)) = active.next() {
            if self.plans[id].transmitter.is_some() {
                return Err(crate::Error::PttActive);
            }
            if active.next().is_some() {
                return Err(crate::Error::SharedRx);
            }
            Some(id.clone())
        } else {
            None
        };
        if let Some(id) = &resume {
            self.finish(id, Ok("stopped")).await?;
        }
        let (grant, permit) = oneshot::channel();
        let tx = Transmit { hz, owner, permit };
        if let Err(e) = self.start(graph, Some(tx)).await {
            if let Some(id) = resume
                && !*self.shutdown.borrow()
                && let Err(restore) = self.start(&id, None).await
            {
                return Err(crate::Error::Rollback(
                    format!("RX restart '{id}' failed: {restore:#}"),
                    Box::new(e),
                ));
            }
            return Err(e);
        }
        self.runs.get_mut(graph).unwrap().resume_rx = resume;
        if *self.shutdown.borrow() || grant.send(()).is_err() {
            self.finish(graph, Err(Arc::new(crate::Error::StartupRelease)))
                .await?;
            return Err(crate::Error::StartupRelease);
        }
        Ok(())
    }

    async fn release_ptt(&mut self, device: &str) -> Result<()> {
        let key = format!("signal-device '{device}'");
        let graph = self
            .runs
            .keys()
            .find(|id| self.plans[*id].transmitter.as_ref() == Some(&key))
            .cloned();
        if let Some(graph) = graph {
            self.finish(&graph, Ok("stopped")).await?;
        }
        Ok(())
    }

    async fn start(&mut self, id: &str, mut tx: Option<Transmit>) -> Result<()> {
        if *self.shutdown.borrow() {
            return Err(crate::Error::Stopping);
        }
        let plan = self.plans.get(id).ok_or(crate::Error::UnknownGraph)?;
        if plan.transmitter.is_some() != tx.is_some() {
            return Err(crate::Error::ExplicitPtt);
        }
        if self.runs.contains_key(id) {
            return Ok(());
        }
        let owner = tx.as_ref().map(|t| t.owner.clone());
        let live: BTreeMap<_, _> = self.runs.values().flat_map(|r| &r.streams).collect();
        let running: BTreeSet<_> = self
            .runs
            .values()
            .flat_map(|r| r.resources.iter().cloned())
            .collect();
        for other in self.runs.keys() {
            let old = &self.plans[other];
            for p in plan
                .order
                .iter()
                .filter(|p| self.runs[other].resources.contains(p))
            {
                if plan.ports(p) != old.ports(p) {
                    return Err(crate::Error::PortConflict(format!(
                        "{p} has different bindings in active graph '{other}'"
                    )));
                }
            }
        }
        if !plan.missing.is_empty() {
            return Err(crate::Error::RequiredPorts(format!(
                "missing required ports: {}",
                plan.missing.join(", ")
            )));
        }
        for flow in &plan.flows {
            if flow.source.kind == "signal-processor" {
                flow.mode()?;
            }
        }
        if !plan.external.is_empty() {
            return Err(crate::Error::NoAdapter(format!(
                "device adapter unavailable for {}",
                plan.external.join(", ")
            )));
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(crate::Error::Generation)?;
        let generation = self.generation;
        let mut streams = BTreeMap::new();
        let mut captures = BTreeMap::new();
        let mut bindings = BTreeMap::<String, BTreeMap<String, PortBinding>>::new();
        for flow in &plan.flows {
            let reused = running.contains(&flow.source.resource());
            let root = live.get(&flow.source.channel);
            let key = flow.source.resource();
            let (pool, source_generation, center) = if reused {
                let root = root.ok_or(crate::Error::StreamMissing)?;
                if !flow.accepts(&root.pool.mode()) {
                    return Err(crate::Error::ModeMismatch(format!(
                        "active mode {} incompatible with {}",
                        plan::describe(&root.pool.mode()),
                        flow.modes()
                    )));
                }
                if root.is_closed() {
                    return Err(crate::Error::Ended(format!(
                        "{}: source generation has ended",
                        flow.source.name()
                    )));
                }
                (root.pool.clone(), root.generation, root.center_hz)
            } else {
                let (mode, center, capacity) = match &self.resources[&key] {
                    Resource::Device(device) => {
                        let modes = flow.choices();
                        if modes.is_empty() {
                            return Err(crate::Error::Capture(format!(
                                "no compatible capture mode: {}",
                                flow.modes()
                            )));
                        }
                        let backend = device.backend.clone();
                        let capture = tokio::task::spawn_blocking(move || backend.open(&modes))
                            .await?
                            .map_err(|e| {
                                crate::Error::IncompatibleMode(
                                    format!("{key}: {}", flow.modes()),
                                    Box::new(e),
                                )
                            })?;
                        let (mode, center, frames) = capture.settings();
                        if !flow.accepts(&mode) {
                            return Err(crate::Error::ActualMode(format!(
                                "actual capture mode {} incompatible with {}",
                                plan::describe(&mode),
                                flow.modes()
                            )));
                        }
                        captures.insert(key, capture);
                        (mode, center, frames)
                    }
                    Resource::Processor(_) => (flow.mode()?, None, BLOCK_FRAMES),
                };
                (
                    BlockPool::with_wait_count(
                        mode,
                        capacity,
                        flow.pool_count,
                        Some(self.pool_waits.clone()),
                    )?,
                    generation,
                    center,
                )
            };
            for ch in &flow.channels {
                if let Some(s) = live.get(ch) {
                    if !(reused && Arc::ptr_eq(&s.pool, &pool)) {
                        return Err(crate::Error::StreamBusy(format!(
                            "channel '{ch}' belongs to another running stream"
                        )));
                    }
                    streams.insert(ch.clone(), Arc::clone(s));
                } else {
                    let slot = &self.slots[ch];
                    let queue = Channel::with_metrics(slot.buffer, slot.metrics.clone())
                        .with_loss_handler(StreamBlock::mark_queue_loss);
                    streams.insert(
                        ch.clone(),
                        Stream::new(Arc::new(queue), pool.clone(), source_generation, center)?,
                    );
                }
            }
            let p = &flow.source;
            bindings.entry(p.resource()).or_default().insert(
                p.port.clone(),
                PortBinding::Output(streams[&p.channel].clone()),
            );
            for p in &flow.sinks {
                bindings.entry(p.resource()).or_default().insert(
                    p.port.clone(),
                    PortBinding::Input(streams[&p.channel].clone()),
                );
            }
        }

        let existing: BTreeSet<_> = live.keys().map(|k| (*k).clone()).collect();
        let order = plan.order.clone();
        let transmitter = plan.transmitter.clone();
        let producer_only: BTreeSet<_> = order
            .iter()
            .filter(|id| {
                plan.flows
                    .iter()
                    .all(|f| !f.sinks.iter().any(|p| p.resource() == **id))
            })
            .cloned()
            .collect();
        let mut started = Vec::<String>::new();
        for sources in [false, true] {
            if sources {
                self.route(Some((id, &streams))).await;
            }
            for p in order
                .iter()
                .filter(|p| producer_only.contains(*p) == sources && !running.contains(*p))
            {
                let processor = self.resources.get_mut(p).unwrap();
                if let Err(e) = processor
                    .begin(
                        p,
                        bindings.remove(p).unwrap(),
                        captures.remove(p),
                        if transmitter.as_ref() == Some(p) {
                            tx.take()
                        } else {
                            None
                        },
                    )
                    .await
                {
                    if let Some(cleanup) = self.release(&started, streams, SPORE_CANCELLED).await {
                        return Err(crate::Error::Rollback(
                            format!("rollback: {cleanup}"),
                            Box::new(e),
                        ));
                    }
                    return Err(e);
                }
                started.push(p.clone());
            }
        }
        for (ch, s) in &streams {
            if !existing.contains(ch) {
                self.slots[ch].bind(s.clone());
            }
        }
        let (stop, monitor) = self.monitor(id, generation, &order, &streams, owner);
        let (result_tx, done) = watch::channel(None);
        self.history.insert(id.to_owned(), done);
        self.runs.insert(
            id.into(),
            Run {
                resume_rx: None,
                generation,
                resources: order,
                failures: Vec::new(),
                streams,
                stop,
                monitor,
                result: result_tx,
            },
        );
        self.count.send_replace(self.runs.len());
        Ok(())
    }

    fn monitor(
        &mut self,
        id: &str,
        generation: u64,
        order: &[String],
        streams: &BTreeMap<String, Arc<Stream>>,
        owner: Option<watch::Receiver<()>>,
    ) -> (watch::Sender<bool>, Monitor) {
        let (stop, mut signal) = watch::channel(false);
        let mut resources =
            FuturesUnordered::<BoxFuture<'static, Result<(), Arc<crate::Error>>>>::new();
        for p in order {
            let mut done = self.resources[p].completion();
            let p = p.clone();
            resources.push(
                async move {
                    done.wait_for(Option::is_some)
                        .await
                        .map_err(|_| Arc::new(crate::Error::Disconnected(p.clone())))?
                        .clone()
                        .unwrap()
                        .map_err(|e| Arc::new(crate::Error::Resource(p.clone(), e.clone())))
                }
                .boxed(),
            );
        }
        for stream in streams.values() {
            let stream = Arc::clone(stream);
            resources.push(
                async move {
                    match stream.wait_closed().await {
                        SPORE_EOF => Ok(()),
                        s => Err(Arc::new(crate::Error::StreamStatus(s))),
                    }
                }
                .boxed(),
            );
        }
        let completed = async move {
            while let Some(done) = resources.next().await {
                done?;
            }
            Ok("eof")
        };
        let monitor = async move {
            let finished = async move {
                let Some(mut owner) = owner else {
                    return completed.await;
                };
                tokio::select! {
                    biased;
                    _ = owner.changed() => {
                        // Explicit release joins the worker and reports its errors via ReleasePtt.
                        // Only owner exit needs an autonomous stop.
                        while owner.changed().await.is_ok() {}
                        Ok("stopped")
                    }
                    result = completed => result,
                }
            };
            tokio::select! {
                _ = signal.wait_for(|stopped| *stopped) => Ok("stopped"),
                result = finished => result,
            }
        }
        .boxed()
        .shared();
        let name = id.to_owned();
        let watch = monitor.clone();
        self.watches
            .push(async move { (name, generation, watch.await) }.boxed());
        (stop, monitor)
    }

    async fn detach_failed(&mut self, id: &str) -> bool {
        let run = &self.runs[id];
        let failed: BTreeSet<_> = run
            .resources
            .iter()
            .filter(|p| {
                self.resources[*p]
                    .completion()
                    .borrow()
                    .as_ref()
                    .is_some_and(Result::is_err)
            })
            .cloned()
            .collect();
        if failed.is_empty() {
            return false;
        }
        let survivors = self.plans[id].survivors(&run.resources, failed);
        if survivors.is_empty() {
            return false;
        }
        let channels = self.plans[id].channels_for(&survivors);
        let mut run = self.runs.remove(id).unwrap();
        let retired: Vec<_> = run
            .resources
            .into_iter()
            .filter(|p| !survivors.contains(p))
            .collect();
        let removed: BTreeMap<_, _> = run
            .streams
            .extract_if(.., |ch, _| !channels.contains(ch))
            .collect();
        let (stop, monitor) = self.monitor(id, run.generation, &survivors, &run.streams, None);
        run.resources = survivors;
        run.stop = stop;
        run.monitor = monitor;
        self.runs.insert(id.into(), run);
        if let Some(cause) = self.release(&retired, removed, SPORE_INTERNAL_ERROR).await {
            self.runs.get_mut(id).unwrap().failures.push(cause);
        }
        true
    }

    async fn route(&mut self, extra: Option<(&str, &BTreeMap<String, Arc<Stream>>)>) {
        let mut routes = BTreeMap::<String, BTreeMap<String, Arc<Stream>>>::new();
        let mut sources = BTreeMap::new();
        for (id, streams) in self
            .runs
            .iter()
            .map(|(id, r)| (id.as_str(), &r.streams))
            .chain(extra)
        {
            for (src, dst) in &self.plans[id].routes {
                let Some(source) = streams.get(src) else {
                    continue;
                };
                if !dst.iter().any(|ch| streams.contains_key(ch)) {
                    continue;
                }
                sources.insert(src.clone(), source.clone());
                let targets = routes.entry(src.clone()).or_default();
                for d in dst {
                    if let Some(s) = streams.get(d) {
                        targets.insert(d.clone(), s.clone());
                    }
                }
            }
        }
        let removed: Vec<_> = self
            .routers
            .keys()
            .filter(|src| !routes.contains_key(*src))
            .cloned()
            .collect();
        for src in removed {
            self.routers.remove(&src).unwrap().stop().await;
        }
        for (src, dst) in routes {
            let dst = dst.into_values().collect();
            if let Some(router) = self.routers.get(&src) {
                router.update(dst);
            } else {
                self.routers
                    .insert(src.clone(), route::Route::start(sources[&src].clone(), dst));
            }
        }
    }

    async fn finish(&mut self, id: &str, mut outcome: Outcome) -> Result<()> {
        let Some(run) = self.runs.remove(id) else {
            return Ok(());
        };
        if let Some(reported) = run.monitor.clone().now_or_never() {
            outcome = reported;
        }
        run.stop.send_replace(true);
        let status = match &outcome {
            Ok("eof") => SPORE_EOF,
            Ok(_) => SPORE_CANCELLED,
            Err(_) => SPORE_INTERNAL_ERROR,
        };
        if let Some(cause) = self.release(&run.resources, run.streams, status).await {
            outcome = Err(cause);
        }
        let mut failures = run.failures;
        if let Some(rx) = run.resume_rx
            && !*self.shutdown.borrow()
            && let Err(e) = self.start(&rx, None).await
        {
            failures.push(Arc::new(crate::Error::RestartRx(rx, Box::new(e))));
        }
        if !failures.is_empty() {
            failures.extend(outcome.err());
            outcome = Err(Arc::new(crate::Error::Shutdown(failures)));
        }
        self.count.send_replace(self.runs.len());
        run.result.send_replace(Some(outcome.clone()));
        outcome.map(|_| ()).map_err(crate::Error::Worker)
    }
    async fn release(
        &mut self,
        resources: &[String],
        streams: BTreeMap<String, Arc<Stream>>,
        status: SporeStatus,
    ) -> Option<Arc<crate::Error>> {
        let mut failures = Vec::new();
        self.route(None).await;
        // Wake all retiring workers before waiting for a single plugin's stop callback.
        let active: BTreeSet<_> = self.runs.values().flat_map(|r| &r.resources).collect();
        for p in resources.iter().filter(|p| !active.contains(p)) {
            self.resources[p].interrupt(status);
        }
        for (ch, s) in &streams {
            if !self.runs.values().any(|r| r.streams.contains_key(ch)) {
                s.end(status);
            }
        }
        for p in resources {
            let processor = self.resources.get_mut(p).unwrap();
            let done = processor.completion();
            let stopped = if active.contains(p) {
                Ok(())
            } else {
                processor.halt().await
            };
            if let Some(Err(e)) = &*done.borrow() {
                failures.push(Arc::new(crate::Error::Resource(p.clone(), e.clone())));
            } else if let Err(e) = stopped {
                failures.push(Arc::new(crate::Error::Resource(p.clone(), Arc::new(e))));
            }
        }
        // Different branches of a shared source use distinct streams but the same pool.
        let mut seen: BTreeSet<_> = self
            .runs
            .values()
            .flat_map(|run| run.streams.values())
            .map(|s| Arc::as_ptr(&s.pool))
            .collect();
        for s in streams.values() {
            if seen.insert(Arc::as_ptr(&s.pool)) {
                s.pool.retire();
            }
        }
        failures.reverse();
        (!failures.is_empty()).then(|| Arc::new(crate::Error::Shutdown(failures)))
    }
}
