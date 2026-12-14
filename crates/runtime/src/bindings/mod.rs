mod grabber;
mod media;
mod recorder;
pub(crate) use media::Sessions;
mod bytes;
mod codec;
pub(crate) mod database;
mod volume;
pub(crate) use volume::Volumes;
mod canvas;
mod channel;
mod console;
mod image;
mod instance;
mod message;
mod model;
mod tensor;
use crate::models::ModelRegistry;
use boa_engine::{Context, JsResult};
pub(crate) use channel::{ChannelAccess, Registry};
use tokio::sync::watch;

pub(crate) fn register(
    ctx: &mut Context,
    vars: &toml::Table,
    stop: watch::Receiver<bool>,
    access: ChannelAccess,
    volumes: Volumes,
    models: ModelRegistry,
    databases: crate::databases::Databases,
) -> JsResult<()> {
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
    console::register(ctx)?;
    instance::register(ctx, vars, stop)?;
    message::register(ctx)?;
    channel::register(ctx, access)
}
