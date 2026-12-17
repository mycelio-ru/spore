use crate::connection;
use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    extract::{DefaultBodyLimit, Request},
    middleware::{self, Next},
};
use std::{io, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    net::TcpListener,
    sync::{Semaphore, oneshot, watch},
    task::{JoinHandle, JoinSet},
    time::{Instant, timeout},
};

#[derive(Clone, Copy, Debug)]
pub struct RequestLimits {
    pub max_request_bytes: usize,
    pub timeout: Duration,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_request_bytes: usize,
    pub max_in_flight: usize,
    pub timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_request_bytes: 1024 * 1024,
            max_in_flight: 16,
            timeout: Duration::from_secs(10),
        }
    }
}

pub struct Server {
    address: SocketAddr,
    shutdown: oneshot::Sender<()>,
    task: JoinHandle<io::Result<()>>,
}

/// Owns the bound socket until every server in a project is ready to start.
pub struct BoundServer {
    address: SocketAddr,
    listener: TcpListener,
    routes: Router,
    limits: Limits,
}

impl BoundServer {
    pub fn start(self) -> Server {
        let (shutdown, stopping) = oneshot::channel();
        let task = tokio::spawn(serve(self.listener, self.routes, self.limits, stopping));
        Server {
            address: self.address,
            shutdown,
            task,
        }
    }
}

impl Server {
    /// Binds before returning. Each server has its own request quota.
    pub async fn bind(address: SocketAddr, routes: Router, limits: Limits) -> Result<Self> {
        Ok(Self::prepare(address, routes, limits, |_| None)
            .await?
            .start())
    }

    /// Selects tighter limits after routing, before the first body read.
    pub async fn prepare(
        address: SocketAddr,
        routes: Router,
        limits: Limits,
        select: impl Fn(&Request) -> Option<RequestLimits> + Clone + Send + Sync + 'static,
    ) -> Result<BoundServer> {
        ensure!(limits.max_request_bytes > 0, "body limit must be positive");
        ensure!(
            (1..=Semaphore::MAX_PERMITS).contains(&limits.max_in_flight),
            "invalid request concurrency"
        );
        ensure!(
            !limits.timeout.is_zero() && Instant::now().checked_add(limits.timeout).is_some(),
            "invalid request timeout"
        );
        let listener = TcpListener::bind(address)
            .await
            .with_context(|| format!("bind HTTP listener {address}"))?;
        let address = listener.local_addr()?;
        let routes = routes
            .layer(DefaultBodyLimit::disable())
            .layer(middleware::from_fn(move |req: Request, next: Next| {
                let mut max_bytes = limits.max_request_bytes;
                if let Some(policy) = select(&req) {
                    max_bytes = max_bytes.min(policy.max_request_bytes);
                    connection::shorten_deadline(&req, policy.timeout.min(limits.timeout));
                }
                crate::request::route(next, req, max_bytes)
            }));
        Ok(BoundServer {
            address,
            listener,
            routes,
            limits,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    /// Stops accepting, drains active requests up to the configured timeout, then cancels them.
    pub async fn stop(self) -> Result<()> {
        let _ = self.shutdown.send(());
        self.task.await??;
        Ok(())
    }
}

async fn serve(
    listener: TcpListener,
    routes: Router,
    limits: Limits,
    mut stopping: oneshot::Receiver<()>,
) -> io::Result<()> {
    let slots = Arc::new(Semaphore::new(limits.max_in_flight));
    let mut connections = JoinSet::new();
    let (drain, _) = watch::channel(());
    loop {
        tokio::select! {
            biased;
            _ = &mut stopping => break,
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            accepted = listener.accept() => {
                let (stream, _) = match accepted {
                    Ok(pair) => pair,
                    Err(e) if matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted) => continue,
                    Err(e) => return Err(e),
                };
                connections.spawn(connection::serve(stream, routes.clone(), limits, slots.clone(), drain.subscribe()));
            }
        }
    }
    drop(listener);
    drain.send_replace(());
    if timeout(limits.timeout, async {
        while connections.join_next().await.is_some() {}
    })
    .await
    .is_err()
    {
        connections.shutdown().await;
    }
    // Upgraded connections complete their own bounded close handshake.
    let _ = timeout(crate::websocket::CLOSE_TIMEOUT, drain.closed()).await;
    Ok(())
}
