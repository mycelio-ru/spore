#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TrySendError<T> {
    #[error("channel full")]
    Full(T),
    #[error("channel closed")]
    Closed(T),
}

impl<T> TrySendError<T> {
    pub fn into_inner(self) -> T {
        match self {
            Self::Full(value) | Self::Closed(value) => value,
        }
    }
}

#[derive(Debug, thiserror::Error, Clone, Copy, PartialEq, Eq)]
pub enum WaitError {
    #[error("channel closed")]
    Closed,
    #[error("channel operation cancelled")]
    Cancelled,
}

#[derive(Debug, thiserror::Error, Clone, Copy, PartialEq, Eq)]
pub enum TryRecvError {
    #[error("channel empty")]
    Empty,
    #[error("channel closed")]
    Closed,
    #[error("channel operation cancelled")]
    Cancelled,
}
