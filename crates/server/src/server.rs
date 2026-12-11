use crate::config::Config;
use anyhow::Result;
use runtime::Runtime;
use tokio::sync::watch;
use tracing::info;
use tracing_subscriber::EnvFilter;

pub struct Server {
    config: Config,
}

impl Server {
    pub fn new(config: Config) -> Self {
        Self { config }
    }

    pub async fn start(self) -> Result<()> {
        let filter = EnvFilter::new(self.config.logging.level);

        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_target(true)
            .init();

        info!("Starting server..");
        let (stop, signal) = watch::channel(false);
        let listener = tokio::spawn(async move {
            tokio::signal::ctrl_c().await?;
            stop.send_replace(true);
            Ok::<_, std::io::Error>(())
        });
        let result = Runtime::new(self.config.runtime).run(signal).await;
        listener.abort();
        if let Ok(signal_result) = listener.await {
            signal_result?;
        }
        result
    }
}
