use crate::Builder;
use crate::errors::{Error, Result};
use crate::{config::Config, metrics::Exporter};
use http::application;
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
        let config = self.config.project;
        let exporter = Exporter::start(config.settings.metrics.clone()).await?;
        let servers_config = config.settings.http_servers.clone();
        let (stop, signal) = watch::channel(false);
        let interrupted = stop.clone();
        let interrupt = tokio::spawn(async move {
            let result = tokio::signal::ctrl_c().await;
            interrupted.send_replace(true);
            result
        });
        let startup = async {
            let runtime = Builder::new(config).prepare(signal.clone()).await?;
            let servers =
                application::start(&servers_config, runtime.dispatcher(), runtime.volumes())
                    .await?;
            Ok::<_, Error>((runtime, servers))
        }
        .await;
        let (runtime, servers) = match startup {
            Ok(ready) => ready,
            Err(error) => {
                interrupt.abort();
                if let Some(exporter) = exporter {
                    if let Err(cleanup) = exporter.stop().await {
                        tracing::warn!(%cleanup, "failed to stop metrics after startup failure");
                    }
                }
                return Err(error);
            }
        };
        let (controller, run) = runtime.controlled(signal);
        let (finished, runtime_done) = oneshot::channel();
        let shutdown = tokio::spawn(supervise(stop, interrupt, runtime_done, servers, exporter));
        let result = run.await;
        drop(controller);
        drop(finished);
        result.map_err(crate::Error::from).and(shutdown.await?)
    }
}

async fn supervise(
    stop: watch::Sender<bool>,
    mut interrupt: tokio::task::JoinHandle<std::io::Result<()>>,
    runtime_done: oneshot::Receiver<()>,
    mut servers: Vec<http::Server>,
    mut exporter: Option<Exporter>,
) -> Result<()> {
    let result = tokio::select! {
        result = &mut interrupt => match result {
            Ok(signal) => signal.map_err(Error::from),
            Err(error) => Err(error.into()),
        },
        _ = runtime_done => Ok(()),
        result = application::wait(&mut servers) => result.map_err(Into::into),
        result = async { exporter.as_mut().unwrap().wait().await }, if exporter.is_some() => {
            exporter = None;
            result
        }
    };
    interrupt.abort();
    stop.send_replace(true);
    let (apps, metrics) = tokio::join!(application::stop(servers), async {
        match exporter {
            Some(exporter) => exporter.stop().await,
            None => Ok(()),
        }
    });
    result.and(apps.map_err(Into::into)).and(metrics)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn lost_listener_stops_runtime_and_reports_address() -> anyhow::Result<()> {
        // Dropping the listener's executor cancels its task without requesting shutdown.
        let server = std::thread::spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(http::Server::bind(
                    ([127, 0, 0, 1], 0).into(),
                    axum::Router::new(),
                    Default::default(),
                ))
        })
        .join()
        .unwrap()?;
        let address = server.local_addr();
        let (stop, signal) = watch::channel(false);
        let (_finished, runtime_done) = oneshot::channel();
        let interrupt = tokio::spawn(std::future::pending());
        let err = tokio::time::timeout(
            Duration::from_secs(3),
            supervise(stop, interrupt, runtime_done, vec![server], None),
        )
        .await?
        .unwrap_err();
        assert!(*signal.borrow());
        assert!(err.to_string().contains(&address.to_string()), "{err:#}");
        assert!(
            matches!(err, crate::Error::Http(http::Error::Listener(_, source)) if matches!(*source, http::Error::Task(ref task) if task.is_cancelled()))
        );
        Ok(())
    }
}
