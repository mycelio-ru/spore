#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Failed to create configuration")]
    Config(#[source] server::Error),
    #[error("Failed to run server")]
    Server(#[source] server::Error),
}
