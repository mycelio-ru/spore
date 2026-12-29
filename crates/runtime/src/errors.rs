use std::borrow::Cow;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, thiserror::Error)]
#[error("{class} [{code}]: {message}")]
pub struct SporeError {
    #[serde(skip)]
    pub class: &'static str,
    pub code: Cow<'static, str>,
    pub source: Cow<'static, str>,
    pub message: String,
    pub retryable: bool,
    pub details: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[source]
    pub cause: Option<Box<Self>>,
}

impl SporeError {
    pub fn new(
        class: &'static str,
        code: impl Into<Cow<'static, str>>,
        source: &'static str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            class,
            code: code.into(),
            source: source.into(),
            message: message.into(),
            retryable: false,
            details: serde_json::json!({}),
            cause: None,
        }
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("audio session closing")]
    AudioClosing,
    #[error("audio device already open")]
    AudioOpen,
    #[error("only mono capture is supported")]
    Mono,
    #[error("audio input is not open")]
    AudioInput,
    #[error("audio output is not open")]
    AudioOutput,
    #[error("{0}")]
    MissingStatement(String),
    #[error("expected namespace or database")]
    Namespace,
    #[error("invalid signup credentials")]
    Signup,
    #[error("invalid signin credentials")]
    Signin,
    #[error("media shutdown timed out")]
    MediaShutdown,
    #[error("collector owner stopped")]
    CollectorStopped,
    #[error("{0}")]
    Collector(String),
    #[error("channel is managed by incoming pipes")]
    IncomingPipe,
    #[error("{0}")]
    JsContext(String),
    #[error("unregistered hook")]
    UnknownHook,
    #[error("hook execution stopped")]
    HookStopped,
    #[error("HTTP startup cancelled")]
    HttpCancelled,
    #[error("empty instance group id")]
    GroupId,
    #[error("{0}")]
    ModuleUnknown(String),
    #[error("collector needs descriptors")]
    Descriptors,
    #[error("{0}")]
    DuplicateDescriptor(String),
    #[error("{0}")]
    InconsistentDescriptor(String),
    #[error("{0}")]
    ReadOnly(String),
    #[error("{0}")]
    RegistryConflict(String),
    #[error("collector is not registered here")]
    NotRegistered,
    #[error("collector was unregistered")]
    Unregistered,
    #[error("{0}")]
    InconsistentFamily(String),
    #[error("reserved registry label")]
    ReservedLabel,
    #[error("registry and family have overlapping labels")]
    LabelOverlap,
    #[error("{0}")]
    MetricLabel(String),
    #[error("{0}")]
    DescriptorConflict(String),
    #[error("{0}")]
    AlreadyRegistered(String),
    #[error("{0}")]
    ReservedVariable(String),
    #[error("reserved histogram label 'le'")]
    HistogramLabel,
    #[error("overlapping variable and constant labels")]
    VariableOverlap,
    #[error("wrong number of label values")]
    LabelCount,
    #[error("series does not exist")]
    MissingSeries,
    #[error("invalid system.metrics.push.username")]
    GatewayUsername,
    #[error("system.metrics.push requires username and password together")]
    GatewayAuth,
    #[error("job must be nonempty")]
    GatewayJob,
    #[error("job and spore_registry are reserved grouping labels")]
    GatewayReserved,
    #[error("reserved grouping label")]
    GatewayGrouping,
    #[error("invalid gateway URL")]
    GatewayDestination,
    #[error("{0}")]
    GatewayMetric(String),
    #[error("{0}")]
    GatewayStatus(String),
    #[error("native metric conflicts with application family")]
    NativeConflict,
    #[error("{0}")]
    Definition(String),
    #[error("system.metrics.path must be an absolute HTTP path without query or fragment")]
    MetricsPath,
    #[error("system.metrics.collect_timeout must be positive")]
    CollectTimeout,
    #[cfg(not(target_os = "linux"))]
    #[error("system.metrics.process requires Linux")]
    ProcessDisabled,
    #[error("use [system.metrics] for the exporter or [[metrics]] for a named registry")]
    MetricsTable,
    #[error("{0}")]
    RegistryId(String),
    #[error("{0}")]
    DuplicateRegistry(String),
    #[error("{0}")]
    UnknownRegistry(String),
    #[error("{0}")]
    DuplicateBinding(String),
    #[error("{0}")]
    RegistryGroup(String),
    #[error("{0}")]
    DuplicateGroup(String),
    #[error("missing model http-client")]
    ModelClient,
    #[error("{0}")]
    ModuleLimit(String),
    #[error("{0}")]
    Capability(String),
    #[error("{0}")]
    CallDepth(String),
    #[error("agent registry already started")]
    RegistryStarted,
    #[error("{0}")]
    WorkerAssigned(String),
    #[error("runtime stopped")]
    Stopped,
    #[error("{0}")]
    DuplicateGroupId(String),
    #[error("agent disposal queue exited")]
    Disposals,
    #[error("agent scheduler exited")]
    Scheduler,
    #[error("notification worker exited")]
    Notification,
    #[error("invalid MCP tool name")]
    McpTool,
    #[error("MCP stdio cannot use url or http_client")]
    McpStdio,
    #[error("invalid MCP command or arguments")]
    McpCommand,
    #[error("MCP args require command")]
    McpArgs,
    #[error("expected MCP url or command")]
    McpMissing,
    #[error("invalid MCP URL")]
    McpUrl,
    #[error("{0}")]
    McpClient(String),
    #[error("MCP controls protocol headers")]
    McpHeaders,
    #[error("MCP URL outside http-client origin")]
    McpOrigin,
    #[error("expected HTTPS MCP URL or loopback HTTP")]
    McpScheme,
    #[error("{0}")]
    Handler(String),
    #[error("{0}")]
    SchemaSource(String),
    #[error("{0}")]
    ToolLimits(String),
    #[error("cannot re-export an MCP tool")]
    Mirror,
    #[error("MCP server cannot mirror arguments into HTTP headers")]
    MirrorArguments,
    #[error("tool access denied")]
    ToolAccess,
    #[error("invalid or consumed tool approval")]
    Approval,
    #[error("input response must be text")]
    InputType,
    #[error("conflicting tool responses")]
    Responses,
    #[error("JS worker {0} lost")]
    WorkerLost(usize),
    #[error("invalid request body")]
    BadInput,
    #[error(transparent)]
    Js(#[from] boa_engine::error::JsErasedError),
    #[error(transparent)]
    Deadline(#[from] tokio::time::error::Elapsed),
    #[error(
        "system.metrics.push.url must be an absolute HTTP(S) base URL without credentials, query or fragment"
    )]
    GatewayUrl,
    #[error(transparent)]
    MediaWorker(std::sync::Arc<Error>),
    #[error(transparent)]
    Native(Box<SporeError>),

    #[error("resolve entrypoint")]
    Entrypoint(#[source] Box<std::io::Error>),

    #[error("{0}: {1}")]
    Hook(String, #[source] Box<Error>),

    #[error("resolve module directory")]
    ModuleDirectory(#[source] Box<std::io::Error>),

    #[error("{0}: {1}")]
    HttpModule(String, #[source] Box<Error>),

    #[error("collector owner stopped")]
    CollectorLost(#[source] Box<tokio::sync::oneshot::error::RecvError>),

    #[error("collector timed out")]
    CollectorTimeout(#[source] Box<tokio::time::error::Elapsed>),

    #[error("system.metrics")]
    SystemMetrics(#[source] Box<Error>),

    #[error("[[metrics]]")]
    NamedRegistry(#[source] Box<toml::de::Error>),

    #[error("{0}: {1}")]
    Registry(String, #[source] Box<Error>),

    #[error("{0}: {1}")]
    LoadModel(String, #[source] Box<inference::Error>),

    #[error("{0}: {1}")]
    WorkerStart(String, #[source] Box<std::io::Error>),

    #[error("JS worker exited during startup")]
    WorkerStartup(#[source] Box<std::sync::mpsc::RecvError>),

    #[error("runtime stopped")]
    ControlStopped(#[source] Box<tokio::sync::oneshot::error::RecvError>),

    #[error("stop signal disconnected")]
    StopDisconnected(#[source] Box<tokio::sync::watch::error::RecvError>),

    #[error("{0}: {1}")]
    Instance(String, #[source] Box<Error>),

    #[error("signal graph controller disconnected")]
    GraphControl(#[source] Box<tokio::sync::watch::error::RecvError>),

    #[error("invalid MCP URL")]
    McpEndpoint(#[source] Box<url::ParseError>),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Agent(#[from] agent::Error),
    #[error(transparent)]
    Access(#[from] access::Error),
    #[error(transparent)]
    Audio(#[from] audio::Error),
    #[error(transparent)]
    Volume(#[from] volume::Error),
    #[error(transparent)]
    Http(#[from] http::Error),
    #[error(transparent)]
    Model(#[from] inference::Error),
    #[error(transparent)]
    Signal(#[from] signal::Error),
    #[error(transparent)]
    Media(#[from] media::Error),
    #[error(transparent)]
    Task(#[from] tokio::task::JoinError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Metrics(#[from] prometheus::Error),
    #[error(transparent)]
    Database(#[from] database::Error),
    #[error(transparent)]
    Surreal(#[from] database::surrealdb::Error),
    #[error(transparent)]
    Watch(#[from] tokio::sync::watch::error::RecvError),
}

impl From<SporeError> for Error {
    fn from(error: SporeError) -> Self {
        Self::Native(Box::new(error))
    }
}

impl Error {
    pub(crate) fn spore(&self) -> Option<&SporeError> {
        match self {
            Self::Native(error) => Some(error),
            _ => None,
        }
    }

    pub(crate) fn worker_lost(&self) -> bool {
        matches!(self, Self::WorkerLost(_))
            || matches!(self, Self::Instance(_,source) if source.worker_lost())
    }
}

#[derive(Debug, thiserror::Error, Clone, Copy)]
pub(crate) enum ToolError {
    #[error("TOOL_TIMEOUT")]
    Timeout,
    #[error("TOOL_INVALID_ARGUMENTS")]
    Arguments,
    #[error("TOOL_INVALID_RESULT")]
    Invalid,
    #[error("TOOL_EXECUTION_FAILED")]
    Failed,
    #[error("TOOL_ACCESS_DENIED")]
    Denied,
    #[error("TOOL_UNAVAILABLE")]
    Unavailable,
    #[error("TOOL_CANCELLED")]
    Cancelled,
    #[error("UNKNOWN_TOOL_RESULT")]
    Unknown,
}
