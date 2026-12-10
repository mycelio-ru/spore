use crate::config::Config;
use anyhow::Result;
use tracing::{info, debug};
use tracing_subscriber::{fmt, EnvFilter};

pub struct Server {
    config: Config,
}

impl Server {
    pub fn new(config: Config) -> Self {
        Self {
            config,
        }
    }

    pub fn start(self) -> Result<()> {
        let filter = EnvFilter::new(self.config.logging.level);

        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_target(true)
            .init();

        info!("Starting server..");
        debug!("DEBUG");
        // Err(anyhow::anyhow!("Something went wrong"))
        Ok(())
    }
}