#[derive(Debug, thiserror::Error)]
pub enum ChatError {
    #[error("{0}")]
    Input(&'static str),
    #[error("{0}")]
    Failure(&'static str),
}
