mod channel;
mod console;
mod image;
mod instance;
mod message;
pub(crate) use channel::{ChannelAccess, Registry};
#[cfg(test)]
pub(crate) use {
    channel::promise,
    image::{snapshot as image_snapshot, wrap as wrap_image},
};

use boa_engine::{Context, JsResult};
use tokio::sync::watch;

pub(crate) fn register(
    ctx: &mut Context,
    vars: &toml::Table,
    stop: watch::Receiver<bool>,
    access: ChannelAccess,
) -> JsResult<()> {
    console::register(ctx)?;
    instance::register(ctx, vars, stop)?;
    message::register(ctx)?;
    channel::register(ctx, access)
}
