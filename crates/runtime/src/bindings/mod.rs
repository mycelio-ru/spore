mod access;
mod agent;
pub(crate) mod errors;
mod event;
pub(crate) use event::freeze;
mod task;
pub(crate) use access::Execution;
mod grabber;
mod media;
mod recorder;
pub(crate) use media::Sessions;
mod bytes;
mod codec;
pub(crate) use codec::tree;
pub(crate) mod database;
pub(crate) mod http;
pub(crate) mod http_client;
pub(crate) mod tool;
mod volume;
pub(crate) mod websocket;
use crate::Volumes;
mod canvas;
mod channel;
mod console;
mod image;
mod instance;
mod message;
pub(crate) use message::HoldsStreamBlocks;
pub(crate) mod audio;
mod metric;
pub(crate) mod signal;
pub(crate) use metric::Pending as PendingMetrics;
pub(crate) use metric::collector;
mod memory;
mod model;
mod tensor;
use crate::models::ModelRegistry;
use boa_engine::{Context, JsResult};
pub(crate) use channel::{ChannelAccess, Registry};

#[derive(Clone)]
#[cfg_attr(test, derive(Default))]
pub(crate) struct Resources {
    pub agents: crate::agents::Registry,
    pub contexts: crate::executor::JsContextRegistry,
    pub execution: crate::execution::ExecutionContext,
    pub shared: Shared,
}

#[derive(Clone)]
#[cfg_attr(test, derive(Default))]
pub(crate) struct Shared {
    pub handlers: std::sync::Arc<crate::executor::hooks::Handlers>,
    #[cfg(all(test, target_os = "linux"))]
    pub probe: Option<crate::pool::benchmark::Probe>,
    pub signals: std::sync::Arc<crate::signal_graph::Signals>,
    pub volumes: Volumes,
    pub http_clients: http_client::Clients,
    pub models: ModelRegistry,
    pub memories: Option<std::sync::Arc<crate::memory::Registry>>,
    pub databases: ::agent::databases::Databases,
    pub metrics: std::sync::Arc<crate::metrics::MetricCatalog>,
}

pub(crate) fn needs_fiber(ctx: &Context) -> bool {
    // Image and Canvas also register Tensor. Codec registers Bytes.
    ctx.has_global_class::<tensor::Tensor>()
        || ctx.has_global_class::<bytes::Bytes>()
        || ctx.has_global_class::<metric::Metric>()
        || ctx
            .get_data::<std::sync::Arc<crate::memory::Registry>>()
            .is_some()
        || ctx.get_data::<Volumes>().is_some_and(|v| !v.is_empty())
}

pub(crate) fn register(
    ctx: &mut Context,
    vars: &toml::Table,
    access: ChannelAccess,
    resources: Resources,
    js: &crate::module::JsOptions,
) -> JsResult<()> {
    let Resources {
        agents,
        contexts: _,
        execution: _,
        shared,
    } = resources;
    let Shared {
        handlers: _,
        #[cfg(all(test, target_os = "linux"))]
        probe,
        signals,
        volumes,
        http_clients,
        models,
        memories,
        databases,
        metrics,
    } = shared;
    #[cfg(all(test, target_os = "linux"))]
    if let Some(probe) = probe {
        probe.install(ctx, access.id)?;
    }
    use crate::module::Capability::*;
    if js.empty() {
        return Ok(());
    }
    errors::register(ctx, js.enabled(Channel))?;
    access::register(ctx)?;
    if js.enabled(Signal) || js.enabled(Audio) || js.enabled(Channel) {
        ctx.insert_data(signals);
    }
    if js.enabled(Signal) {
        signal::register(ctx)?;
    }
    if js.enabled(Audio) {
        audio::register(ctx)?;
    }
    if js.enabled(Metric) || js.enabled(Model) || js.enabled(Database) {
        ctx.insert_data(metrics);
    }
    if js.enabled(Metric) {
        collector::install(ctx);
        ctx.insert_data(PendingMetrics::default());
        ctx.register_global_class::<metric::Metric>()?;
    }
    if js.enabled(Database) {
        database::register(ctx, databases)?;
    }
    if js.enabled(Media) {
        ctx.insert_data(std::cell::RefCell::new(Sessions::default()));
        ctx.register_global_class::<grabber::Grabber>()?;
        ctx.register_global_class::<recorder::Recorder>()?;
    }
    if js.enabled(Image) {
        ctx.register_global_class::<image::Frame>()?;
    }
    if js.enabled(Tensor) {
        ctx.register_global_class::<tensor::Tensor>()?;
    }
    if js.enabled(Memory) {
        if let Some(memories) = memories {
            ctx.insert_data(memories);
        }
        ctx.register_global_class::<memory::Memory>()?;
        ctx.register_global_class::<memory::MemoryEntry>()?;
    }
    if js.enabled(Agent) {
        let mut agents = agents;
        // Anonymous HTTP requests have no stable identity to share private dialogs.
        if self::access::policy(ctx).initiator() == "anonymous" {
            agents.store = Default::default();
        } else if let Some(client) = agents.local_client.take() {
            ctx.insert_data(client);
        }
        ctx.insert_data(agents);
        if js.enabled(Message) {
            ctx.insert_data(event::ChannelConversion);
        }
        ctx.register_global_class::<event::Event>()?;
        task::register(ctx)?;
        ctx.register_global_class::<agent::Agent>()?;
    }
    if js.enabled(Tool) {
        ctx.register_global_class::<tool::Tool>()?;
    }
    if js.enabled(Model) || js.enabled(Agent) {
        ctx.insert_data(models);
    }
    if js.enabled(Model) {
        ctx.register_global_class::<model::Model>()?;
    }
    if js.enabled(Canvas) {
        ctx.register_global_class::<canvas::Canvas>()?;
    }
    if js.enabled(Bytes) {
        ctx.register_global_class::<bytes::Bytes>()?;
    }
    if js.enabled(Codec) {
        ctx.register_global_class::<codec::Codec>()?;
    }
    if js.enabled(Volume) {
        volume::register(ctx, volumes)?;
    }
    if js.enabled(Websocket) {
        ctx.register_global_class::<websocket::Socket>()?;
    }
    if js.enabled(HttpClient) {
        ctx.insert_data(http_clients);
        ctx.register_global_class::<http_client::HttpClient>()?;
    }
    if js.enabled(Console) {
        console::register(ctx)?;
    }
    if js.enabled(Instance) {
        instance::register(ctx, vars)?;
    }
    if js.enabled(Message) {
        message::register(ctx)?;
    }
    if js.enabled(Channel) {
        channel::register(ctx, access)?;
    }
    Ok(())
}
