use crate::Limits;
use axum::{
    Router,
    body::{Body, Bytes, HttpBody},
    response::{IntoResponse, Response},
};
use hyper::{
    Method, Request, StatusCode,
    body::{Frame, Incoming, SizeHint},
    header,
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    convert::Infallible,
    future::{Future, poll_fn},
    io,
    pin::{Pin, pin},
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    time::{Duration, Instant, sleep},
};
use tower::ServiceExt;

struct Exchange {
    _slot: Option<OwnedSemaphorePermit>,
    deadline: Instant,
    body_finished: bool,
}

type Active = Arc<Mutex<Option<Exchange>>>;

#[derive(Clone)]
struct Timing {
    start: Instant,
    active: Active,
}

pub(crate) fn shorten_deadline(req: &Request<Body>, timeout: Duration) {
    let timing = req
        .extensions()
        .get::<Timing>()
        .expect("dispatched request");
    if let Some(exchange) = timing.active.lock().unwrap().as_mut() {
        exchange.deadline = timing.start + timeout;
    }
}

pub(crate) async fn serve(
    stream: TcpStream,
    routes: Router,
    limits: Limits,
    slots: Arc<Semaphore>,
    mut drain: watch::Receiver<()>,
) {
    let active = Active::default();
    let socket = Socket {
        stream,
        active: active.clone(),
    };
    let server_stop = drain.clone();
    let service = service_fn(|mut request: Request<Incoming>| {
        request.extensions_mut().insert(server_stop.clone());
        dispatch(request, routes.clone(), limits, &slots, active.clone())
    });
    let mut builder = http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(limits.timeout);
    let mut conn = pin!(
        builder
            .serve_connection(TokioIo::new(socket), service)
            .with_upgrades()
    );
    let mut timer = pin!(sleep(limits.timeout));
    let mut draining = false;
    loop {
        tokio::select! {
            _ = drain.changed(), if !draining => {
                conn.as_mut().graceful_shutdown();
                draining = true;
            }
            _ = poll_fn(|cx| {
                if active.lock().unwrap().as_ref().is_some_and(|e| Instant::now() >= e.deadline) {
                    return Poll::Ready(());
                }
                if conn.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(());
                }
                // A slow socket can stop Hyper polling the body. Drive the deadline on the connection itself.
                if let Some(exchange) = active.lock().unwrap().as_ref() {
                    if timer.deadline() != exchange.deadline {
                        timer.as_mut().reset(exchange.deadline);
                    }
                    return timer.as_mut().poll(cx);
                }
                Poll::Pending
            }) => break,
        }
    }
    // Hyper can hand the socket to an upgraded protocol after flushing the handshake.
    active.lock().unwrap().take();
}

async fn dispatch(
    mut req: Request<Incoming>,
    routes: Router,
    limits: Limits,
    slots: &Arc<Semaphore>,
    active: Active,
) -> Result<Response, Infallible> {
    let slot = slots.clone().try_acquire_owned().ok();
    let admitted = slot.is_some();
    let start = Instant::now();
    *active.lock().unwrap() = Some(Exchange {
        _slot: slot,
        deadline: start + limits.timeout,
        body_finished: false,
    });
    let head = req.method() == Method::HEAD;
    let mut response = if admitted {
        req.extensions_mut().insert(Timing {
            start,
            active: active.clone(),
        });
        routes.oneshot(req.map(Body::new)).await?
    } else {
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    };
    match response.status() {
        StatusCode::NO_CONTENT | StatusCode::NOT_MODIFIED | StatusCode::RESET_CONTENT => {
            response.headers_mut().remove(header::CONTENT_LENGTH);
            response.headers_mut().remove(header::TRANSFER_ENCODING);
            if response.status() == StatusCode::RESET_CONTENT {
                response.headers_mut().insert(
                    header::CONTENT_LENGTH,
                    header::HeaderValue::from_static("0"),
                );
            }
            *response.body_mut() = Body::empty();
        }
        _ if head => *response.body_mut() = Body::empty(),
        _ => {}
    }
    Ok(response.map(|body| Body::new(ResponseBody { body, active })))
}

struct ResponseBody {
    body: Body,
    active: Active,
}

impl HttpBody for ResponseBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        Pin::new(&mut self.body).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

impl Drop for ResponseBody {
    fn drop(&mut self) {
        if let Some(exchange) = self.active.lock().unwrap().as_mut() {
            exchange.body_finished = true;
        }
    }
}

// Hyper can drop the last body frame while its bytes are still queued for the socket.
struct Socket {
    stream: TcpStream,
    active: Active,
}

impl AsyncRead for Socket {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Socket {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(Pin::new(&mut self.stream).poll_flush(cx))?;
        let mut active = self.active.lock().unwrap();
        if active.as_ref().is_some_and(|e| e.body_finished) {
            active.take();
        }
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}
