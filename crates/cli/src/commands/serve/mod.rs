use std::path::PathBuf;
use anyhow::Context;
use server::{server::Server, config::Config};
use anyhow::Result;

pub fn run(config_path: PathBuf) -> Result<()> {
    let config = Config::new(config_path).context("Failed to create configuration")?;
    Server::new(config).start().context("Failed to start server")
}