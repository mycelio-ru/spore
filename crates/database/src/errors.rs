use std::time::Duration;
use surrealdb::Error as SdkError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum OpenError {
    #[error("database connection failed: {0}")]
    Connection(#[source] SdkError),
    #[error("database authentication failed")]
    Authentication(#[source] SdkError),
    #[error("database namespace/database selection failed: {0}")]
    Selection(#[source] SdkError),
    #[error("database session open timed out after {0:?}")]
    Timeout(Duration),
}

#[derive(Debug, Error)]
pub enum ConfirmationError {
    #[error("request timed out after {0:?}")]
    Timeout(Duration),
    #[error("{0}")]
    Transport(#[source] Box<SdkError>),
    #[error("could not decode the database reply: {0}")]
    InvalidResponse(#[source] Box<SdkError>),
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("database read failed")]
    ReadFailed,
    #[error("database read deadline exceeded")]
    ReadDeadline,
    #[error("database unavailable after {attempts} read attempts")]
    ReadUnavailable { attempts: u32 },
    #[error("database request failed: {0}")]
    Request(#[source] Box<SdkError>),
    #[error("database statement {index} failed: {source}")]
    Statement { index: usize, source: Box<SdkError> },
    #[error("could not convert database response for statement {index}: {reason}")]
    Conversion { index: usize, reason: String },
    #[error("database request was not confirmed; write outcome is unknown: {0}")]
    OutcomeUnknown(#[source] ConfirmationError),
    #[error("database table name must not be empty")]
    EmptyTable,
}

#[derive(Debug, PartialEq, Eq, Error)]
pub enum VectorError {
    #[error("expected a float32 tensor")]
    Dtype,
    #[error("expected tensor shape [D] or [1, D] with D > 0")]
    Shape,
    #[error("expected a nonempty sequence of packed little-endian float32 values")]
    PackedLength,
    #[error("vector coordinate {0} must be finite")]
    NonFinite(usize),
}
