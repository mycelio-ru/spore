mod grabber;
mod media;
mod recorder;
pub(crate) use media::Sessions;
mod bytes;
mod codec;
pub(crate) mod database;
pub(crate) mod http;
pub(crate) mod http_client;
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
mod model;
mod tensor;
use crate::models::ModelRegistry;
use boa_engine::{Context, JsResult};
pub(crate) use channel::{ChannelAccess, Registry};
use tokio::sync::watch;

#[derive(Clone)]
#[cfg_attr(test, derive(Default))]
pub(crate) struct Resources {
    pub signals: std::sync::Arc<crate::signal_graph::Signals>,
    pub volumes: Volumes,
    pub http_clients: http_client::Clients,
    pub models: ModelRegistry,
    pub databases: crate::databases::Databases,
    pub metrics: std::sync::Arc<crate::metrics::MetricCatalog>,
}

pub(crate) fn register(
    ctx: &mut Context,
    vars: &toml::Table,
    stop: watch::Receiver<bool>,
    access: ChannelAccess,
    resources: Resources,
) -> JsResult<()> {
    let Resources {
        signals,
        volumes,
        http_clients,
        models,
        databases,
        metrics,
    } = resources;
    ctx.insert_data(signals);
    signal::register(ctx)?;
    audio::register(ctx)?;
    ctx.insert_data(metrics);
    collector::install(ctx);
    ctx.insert_data(PendingMetrics::default());
    ctx.register_global_class::<metric::Metric>()?;
    ctx.insert_data(models);
    database::register(ctx, databases)?;
    ctx.insert_data(std::cell::RefCell::new(Sessions::default()));
    ctx.register_global_class::<grabber::Grabber>()?;
    ctx.register_global_class::<recorder::Recorder>()?;
    ctx.register_global_class::<image::Frame>()?;
    ctx.register_global_class::<tensor::Tensor>()?;
    ctx.register_global_class::<model::Model>()?;
    ctx.register_global_class::<canvas::Canvas>()?;
    ctx.register_global_class::<bytes::Bytes>()?;
    ctx.register_global_class::<codec::Codec>()?;
    volume::register(ctx, volumes)?;
    ctx.insert_data(http_clients);
    ctx.register_global_class::<http_client::HttpClient>()?;
    ctx.register_global_class::<websocket::Socket>()?;
    console::register(ctx)?;
    instance::register(ctx, vars, stop)?;
    message::register(ctx)?;
    channel::register(ctx, access)
}
