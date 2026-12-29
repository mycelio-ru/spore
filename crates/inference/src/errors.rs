pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Dynamic(#[from] ort::LoadDynamicError),
    #[error("{0}")]
    UnsupportedCapability(String),
    #[error("enable_thinking requires openai-chat")]
    ThinkingEngine,
    #[error("model name must be nonempty")]
    EmptyModel,
    #[error("{0}")]
    UnknownClient(String),
    #[error("set base_url exactly once on the model or http-client")]
    BaseUrlCount,
    #[error("base_url must end in / without credentials, query or fragment")]
    BaseUrl,
    #[error("invalid api_key")]
    ApiKey,
    #[error("api_key conflicts with http-client Authorization")]
    Authorization,
    #[error("parallel_tool_calls requires tools")]
    ParallelTools,
    #[error("invalid model request capacity")]
    Capacity,
    #[error("invalid model retry settings")]
    Retry,
    #[error("resolve executable directory")]
    Executable,
    #[error("OrtGetApiBase returned null")]
    NullApi,
    #[error("ONNX Runtime returned a null version string")]
    NullVersion,
    #[error("{0}")]
    ApiVersion(String),
    #[error("device_id must be nonnegative")]
    DeviceId,
    #[error("{0}")]
    InputCount(String),
    #[error("expected at least one model output")]
    MissingOutput,
    #[error("{0}")]
    PortType(String),
    #[error("{0}")]
    ExpectedTensor(String),
    #[error("{0}")]
    InputType(String),
    #[error("{0}")]
    InputRank(String),
    #[error("{0}")]
    InputDimension(String),
    #[error("expected tensor output")]
    OutputTensor,
    #[error("{0}")]
    OutputType(String),
    #[error("load ONNX model '{}' on {provider}", path.display())]
    LoadModel {
        path: std::path::PathBuf,
        provider: crate::ModelProvider,
        #[source]
        source: Box<Error>,
    },
    #[error("load ONNX Runtime from {} (ORT_DYLIB_PATH)", .0.display())]
    LoadRuntime(std::path::PathBuf, #[source] Box<Error>),
    #[error("read ONNX output '{0}'")]
    Output(String, #[source] Box<Error>),
    #[error("register CUDAExecutionProvider")]
    Cuda(#[source] ort::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Ort(#[from] ort::Error),
    #[error(transparent)]
    Library(#[from] libloading::Error),
    #[error(transparent)]
    Encoding(#[from] std::str::Utf8Error),
    #[error(transparent)]
    Integer(#[from] std::num::TryFromIntError),
    #[error(transparent)]
    Tensor(#[from] tensor::TensorError),
    #[error(transparent)]
    Shape(#[from] ndarray::ShapeError),
    #[error(transparent)]
    Http(#[from] http::Error),
    #[error(transparent)]
    Url(#[from] url::ParseError),
    #[error(transparent)]
    Header(#[from] http::http::header::InvalidHeaderValue),
}
