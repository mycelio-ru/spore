use crate::Result;
use crate::connection;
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
    task: Option<JoinHandle<io::Result<()>>>,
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
            task: Some(task),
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
        if limits.max_request_bytes == 0 {
            return Err(crate::Error::BodyLimit);
        }
        if !(1..=Semaphore::MAX_PERMITS).contains(&limits.max_in_flight) {
            return Err(crate::Error::Concurrency);
        }
        if !(!limits.timeout.is_zero() && Instant::now().checked_add(limits.timeout).is_some()) {
            return Err(crate::Error::Timeout);
        }
        let listener = TcpListener::bind(address)
            .await
            .map_err(|e| crate::Error::Bind(address, e))?;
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

    /// Wait without initiating shutdown. A cancelled wait can be resumed by stop.
    pub async fn wait(&mut self) -> Result<()> {
        if let Some(task) = &mut self.task {
            let result = task.await;
            self.task = None;
            result??;
        }
        Ok(())
    }

    /// Stops accepting, drains active requests up to the configured timeout, then cancels them.
    pub async fn stop(mut self) -> Result<()> {
        let _ = self.shutdown.send(());
        if let Some(task) = self.task.take() {
            task.await??;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn wait_reports_listener_failure_before_shutdown() -> Result<()> {
        let (shutdown, _stopping) = oneshot::channel();
        let mut server = Server {
            address: ([127, 0, 0, 1], 0).into(),
            shutdown,
            task: Some(tokio::spawn(async {
                Err(io::Error::other("accept failed"))
            })),
        };
        assert_eq!(
            server.wait().await.unwrap_err().to_string(),
            "accept failed"
        );
        server.stop().await
    }
}
