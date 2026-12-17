use crate::{config::Config, http, metrics::Exporter};
use anyhow::Result;
use runtime::Runtime;
use tokio::sync::{oneshot, watch};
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
        let config = self.config.runtime;
        let exporter = Exporter::start(config.metrics.clone()).await?;
        let servers_config = config.http_servers.clone();
        let (stop, signal) = watch::channel(false);
        let mut interrupt = tokio::spawn(async move {
            let result = tokio::signal::ctrl_c().await;
            stop.send_replace(true);
            result
        });
        let startup = async {
            let runtime = Runtime::new(config).prepare(signal.clone()).await?;
            let servers = http::start(&servers_config, &runtime).await?;
            Ok::<_, anyhow::Error>((runtime, servers))
        }
        .await;
        let (runtime, servers) = match startup {
            Ok(ready) => ready,
            Err(error) => {
                interrupt.abort();
                if let Some(exporter) = exporter {
                    exporter.stop().await?;
                }
                return Err(error);
            }
        };
        let (finished, runtime_done) = oneshot::channel::<()>();
        let shutdown = tokio::spawn(async move {
            let signal_result = tokio::select! {
                result = &mut interrupt => Some(result),
                _ = runtime_done => { interrupt.abort(); None }
            };
            let (apps, metrics) = tokio::join!(http::stop(servers), async {
                if let Some(exporter) = exporter {
                    exporter.stop().await?;
                }
                Ok::<_, anyhow::Error>(())
            });
            if let Some(result) = signal_result {
                result??;
            }
            apps.and(metrics)
        });
        let result = runtime.run(signal).await;
        drop(finished);
        result.and(shutdown.await?)
    }
}
