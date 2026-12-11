use anyhow::Context;
use anyhow::Result;
use server::{config::Config, server::Server};
use std::path::PathBuf;

pub async fn run(config_path: PathBuf) -> Result<()> {
    let config = Config::new(config_path).context("Failed to create configuration")?;
    Server::new(config)
        .start()
        .await
        .context("Failed to run server")
}
