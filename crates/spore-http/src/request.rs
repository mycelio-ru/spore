use axum::{
    body::{Body, HttpBody},
    middleware::Next,
    response::{IntoResponse, Response},
};
use futures_util::stream;
use http_body_util::{BodyExt, LengthLimitError, Limited, StreamBody};
use hyper::{Request, StatusCode};
use std::{
    error::Error,
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Poll, ready},
};
use tokio::sync::Mutex;

fn read_error(error: &axum::Error) -> StatusCode {
    let mut source = error.source();
    while let Some(cause) = source {
        if cause.is::<LengthLimitError>() {
            return StatusCode::PAYLOAD_TOO_LARGE;
        }
        source = cause.source();
    }
    StatusCode::BAD_REQUEST
}

pub(crate) async fn route(next: Next, req: Request<Body>, limit: usize) -> Response {
    let (parts, incoming) = req.into_parts();
    if let Some(length) = incoming.size_hint().exact() {
        if length > limit as u64 {
            return StatusCode::PAYLOAD_TOO_LARGE.into_response();
        }
        return next.run(Request::from_parts(parts, incoming)).await;
    }

    // Unknown length: let the handler read live, then check any unread tail before committing headers.
    let input = Arc::new(Mutex::new(Ok(Body::new(Limited::new(incoming, limit)))));
    let reader = input.clone();
    let mut lock = Box::pin(reader.clone().lock_owned());
    let frames = stream::poll_fn(move |cx| {
        let mut state = ready!(lock.as_mut().poll(cx));
        lock.as_mut().set(reader.clone().lock_owned());
        let Ok(body) = state.as_mut() else {
            return Poll::Ready(None);
        };
        // Release the guard even on Pending: a handler can hand a partially polled body to its response.
        let frame = ready!(Pin::new(body).poll_frame(cx));
        if let Some(Err(error)) = &frame {
            *state = Err(read_error(error));
        }
        Poll::Ready(frame)
    });
    let body = Body::new(StreamBody::new(frames));
    let response = next.run(Request::from_parts(parts, body)).await;
    let mut reader = input.lock().await;
    let unread = match reader.as_mut() {
        Ok(body) => body,
        Err(status) => return status.into_response(),
    };
    if Arc::strong_count(&input) > 1 {
        // A streaming echo may return the request body itself. Preserve its remaining frames and trailers.
        match std::mem::take(unread).collect().await {
            Ok(tail) => *unread = Body::new(tail),
            Err(error) => return read_error(&error).into_response(),
        }
    } else {
        while let Some(frame) = unread.frame().await {
            if let Err(error) = frame {
                return read_error(&error).into_response();
            }
        }
    }
    response
}
