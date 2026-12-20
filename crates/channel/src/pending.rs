use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::sync::{mpsc, oneshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitError {
    Closed,
    Cancelled,
}

impl std::fmt::Display for WaitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Closed => "channel closed",
            Self::Cancelled => "channel operation cancelled",
        })
    }
}
impl std::error::Error for WaitError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TryRecvError {
    Empty,
    Closed,
    Cancelled,
}

/// An explicit None completes a waiter at EOF. A dropped sender means cancellation.
pub enum Pending<T> {
    One(oneshot::Receiver<Option<T>>),
    Rendezvous(mpsc::Receiver<Option<T>>),
}

impl<T> Pending<T> {
    pub fn try_recv(&mut self) -> Result<T, TryRecvError> {
        match self {
            Self::One(rx) => rx.try_recv().map_err(|error| match error {
                oneshot::error::TryRecvError::Empty => TryRecvError::Empty,
                oneshot::error::TryRecvError::Closed => TryRecvError::Cancelled,
            }),
            Self::Rendezvous(rx) => rx.try_recv().map_err(|error| match error {
                mpsc::error::TryRecvError::Empty => TryRecvError::Empty,
                mpsc::error::TryRecvError::Disconnected => TryRecvError::Cancelled,
            }),
        }?
        .ok_or(TryRecvError::Closed)
    }

    pub fn close(&mut self) {
        match self {
            Self::One(rx) => rx.close(),
            Self::Rendezvous(rx) => rx.close(),
        }
    }

    pub fn blocking_recv(self) -> Result<T, WaitError> {
        match self {
            Self::One(rx) => rx.blocking_recv().ok(),
            Self::Rendezvous(mut rx) => rx.blocking_recv(),
        }
        .ok_or(WaitError::Cancelled)?
        .ok_or(WaitError::Closed)
    }
}

impl<T> Future for Pending<T> {
    type Output = Result<T, WaitError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match self.get_mut() {
            Self::One(rx) => Pin::new(rx).poll(cx).map(Result::ok),
            Self::Rendezvous(rx) => rx.poll_recv(cx),
        }
        .map(|v| v.ok_or(WaitError::Cancelled)?.ok_or(WaitError::Closed))
    }
}
