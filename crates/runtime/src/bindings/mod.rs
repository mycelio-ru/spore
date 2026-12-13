mod bytes;
mod codec;
mod volume;
pub(crate) use volume::Volumes;
mod canvas;
mod channel;
mod console;
mod image;
mod instance;
mod message;
use boa_engine::{Context, JsResult};
pub(crate) use channel::{ChannelAccess, Registry};
use tokio::sync::watch;

pub(crate) fn register(
    ctx: &mut Context,
    vars: &toml::Table,
    stop: watch::Receiver<bool>,
    access: ChannelAccess,
    volumes: Volumes,
) -> JsResult<()> {
    ctx.register_global_class::<image::Frame>()?;
    ctx.register_global_class::<canvas::Canvas>()?;
    ctx.register_global_class::<bytes::Bytes>()?;
    ctx.register_global_class::<codec::Codec>()?;
    volume::register(ctx, volumes)?;
    console::register(ctx)?;
    instance::register(ctx, vars, stop)?;
    message::register(ctx)?;
    channel::register(ctx, access)
}
