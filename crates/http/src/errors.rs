pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("unsupported HTTP method")]
    Method(#[source] <axum::routing::MethodFilter as TryFrom<axum::http::Method>>::Error),
    #[error("client timeout must be positive")]
    ClientTimeout,
    #[error("response limit must be positive")]
    ResponseLimit,
    #[error("URL is outside the configured origin")]
    Origin,
    #[error("expected HTTP(S) URL")]
    Scheme,
    #[error("WebSocket URL contains a fragment")]
    Fragment,
    #[error("transport controls Sec-WebSocket headers")]
    ManagedHandshake,
    #[error("invalid WebSocket handshake response")]
    InvalidHandshake,
    #[error("expected absolute HTTP(S) URL")]
    AbsoluteUrl,
    #[error("expected URL with a host")]
    MissingHost,
    #[error("header value must be a string")]
    HeaderString,
    #[error("expected a header pair")]
    HeaderPair,
    #[error("header name must be a string")]
    HeaderKey,
    #[error("expected a header table or array of pairs")]
    HeaderTable,
    #[error("body limit must be positive")]
    BodyLimit,
    #[error("invalid request concurrency")]
    Concurrency,
    #[error("invalid request timeout")]
    Timeout,
    #[error("expected text or binary")]
    MessageType,
    #[error("WebSocket write interrupted")]
    Interrupted,
    #[error("WebSocket task ended")]
    TaskEnded,
    #[error("WebSocket closing")]
    Closing,
    #[error("WebSocket closed")]
    Closed,
    #[error("HTTP listener {0} exited unexpectedly")]
    ListenerExited(std::net::SocketAddr),
    #[error("bind HTTP listener {0}")]
    Bind(std::net::SocketAddr, #[source] std::io::Error),
    #[error("HTTP listener {0}")]
    Listener(std::net::SocketAddr, #[source] Box<Error>),
    #[error("http-server '{0}' at {1}")]
    Server(String, String, #[source] Box<Error>),
    #[error("WebSocket handshake returned {0}")]
    Handshake(axum::http::StatusCode),
    #[error("HTTP response exceeds {0} bytes")]
    ResponseTooLarge(usize),
    #[error("WebSocket message exceeds {0} bytes")]
    MessageTooLarge(usize),
    #[error("transport controls header '{0}'")]
    ManagedHeader(String),
    #[error("duplicate header '{0}'")]
    DuplicateHeader(String),
    #[error("invalid header name")]
    HeaderName(#[source] axum::http::header::InvalidHeaderName),
    #[error("invalid header value")]
    HeaderValue(#[from] axum::http::header::InvalidHeaderValue),
    #[error("too many headers")]
    HeaderCount(#[source] axum::http::header::MaxSizeReached),
    #[error(transparent)]
    WebSocket(Box<tokio_tungstenite::tungstenite::Error>),
    #[error(transparent)]
    Session(std::sync::Arc<Error>),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Volume(#[from] volume::Error),
    #[error(transparent)]
    Task(#[from] tokio::task::JoinError),
    #[error(transparent)]
    Request(#[from] reqwest::Error),
    #[error(transparent)]
    Url(#[from] url::ParseError),
    #[error(transparent)]
    Deadline(#[from] tokio::time::error::Elapsed),
    #[error(transparent)]
    Upgrade(#[from] hyper::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Yaml(#[from] yaml_serde::Error),
}

impl From<tokio_tungstenite::tungstenite::Error> for Error {
    fn from(e: tokio_tungstenite::tungstenite::Error) -> Self {
        Self::WebSocket(Box::new(e))
    }
}
