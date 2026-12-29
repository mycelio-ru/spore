#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error("unknown variable")]
    UnknownVariable,
    #[error(transparent)]
    Utf8(#[from] std::str::Utf8Error),
    #[error("failed to start DSP worker")]
    Worker(#[from] std::io::Error),
}
