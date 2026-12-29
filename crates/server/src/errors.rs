pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    EmbeddingModel(String),
    #[error("retention ttl requires a positive duration such as 30d")]
    Ttl,
    #[error("{0}")]
    VolumeMissing(String),
    #[error("{0}")]
    ReadOnly(String),
    #[error("{0}")]
    Limits(String),
    #[error("{0}")]
    AgentId(String),
    #[error("{0}")]
    AgentDuplicate(String),
    #[error("{0}")]
    ArtifactsWritable(String),
    #[error("{0}")]
    RemoteOptions(String),
    #[error("{0}")]
    RemoteTools(String),
    #[error("{0}")]
    CardUrl(String),
    #[error("{0}")]
    UnknownClient(String),
    #[error("{0}")]
    CardOrigin(String),
    #[error("{0}")]
    Context(String),
    #[error("{0}")]
    EmptyInstruction(String),
    #[error("{0}")]
    MissingModel(String),
    #[error("{0}")]
    AgentModel(String),
    #[error("{0}")]
    ChatModel(String),
    #[error("{0}")]
    RecoveryDatabase(String),
    #[error("{0}")]
    RecoveryStorage(String),
    #[error("{0}")]
    AgentDatabase(String),
    #[error("{0}")]
    TargetDuplicate(String),
    #[error("{0}")]
    InputHandler(String),
    #[error("{0}")]
    HookPoint(String),
    #[error("{0}")]
    TaskHook(String),
    #[error("{0}")]
    TargetUnknown(String),
    #[error("{0}")]
    RequestDenied(String),
    #[error("{0}")]
    RunDenied(String),
    #[error("database declarations must use [[database]]")]
    Databases,
    #[error("expected a [[database]] table")]
    DatabaseTable,
    #[error("missing database id")]
    DatabaseId,
    #[error("{0}")]
    DuplicateDatabase(String),
    #[error("{0}")]
    DatabaseMetrics(String),
    #[error("{0}")]
    DatabaseConfig(String),
    #[error("{0}")]
    Credential(String),
    #[error("expected a [runtime.database] table")]
    SystemDatabase,
    #[error("missing endpoint")]
    Endpoint,
    #[error("missing mode")]
    Mode,
    #[error("unknown mode (expected external or embedded)")]
    UnknownMode,
    #[error("{0}")]
    DatabaseField(String),
    #[error("retry must be a table")]
    Retry,
    #[error("invalid retry settings")]
    RetrySettings,
    #[error("{0}")]
    Delay(String),
    #[error("retry.initial_delay exceeds retry.max_delay")]
    DelayRange,
    #[error("retry.multiplier must be a positive integer")]
    Multiplier,
    #[error("username and password must be set together")]
    Auth,
    #[error("{0}")]
    Background(String),
    #[error("{0}")]
    HookModule(String),
    #[error("empty hook handler")]
    HookHandler,
    #[error("cannot expose a remote agent")]
    ExposeRemote,
    #[error("{0}")]
    ExposeServer(String),
    #[error("A2A card and RPC paths must differ")]
    ExposePaths,
    #[error("{0}")]
    ExposeConflict(String),
    #[error("expected HTTPS public_url or a loopback listener")]
    PublicUrl,
    #[error("invalid A2A public_url or path")]
    PublicPath,
    #[error("empty public agent name or description")]
    PublicName,
    #[error("invalid or duplicate A2A skill")]
    Skill,
    #[error("{0}")]
    Mime(String),
    #[error("artifact_inline_size requires artifact_output_modes")]
    ArtifactModes,
    #[error("empty http-client id")]
    ClientId,
    #[error("{0}")]
    ClientDuplicate(String),
    #[error("{0}")]
    ResponseLimit(String),
    #[error("{0}")]
    Token(String),
    #[error("{0}")]
    Principal(String),
    #[error("{0}")]
    Clients(String),
    #[error("invalid timeout")]
    HttpTimeout,
    #[error("{0}")]
    Path(String),
    #[error("{0}")]
    Parameter(String),
    #[error("{0}")]
    RepeatedParameter(String),
    #[error("{0}")]
    TooManyParameters(String),
    #[error("empty http-server id")]
    ServerId,
    #[error("{0}")]
    DuplicateServer(String),
    #[error("{0}")]
    McpId(String),
    #[error("{0}")]
    McpServer(String),
    #[error("{0}")]
    McpConflict(String),
    #[error("{0}")]
    McpTools(String),
    #[error("{0}")]
    McpObject(String),
    #[error("invalid max_in_flight")]
    Inflight,
    #[error("max_request_size must be positive")]
    RequestLimit,
    #[error("{0}")]
    HttpModule(String),
    #[error("HTTP handlers require JS capability bytes")]
    HttpJs,
    #[error("WebSocket handlers require JS capability websocket")]
    WebsocketJs,
    #[error("{0}")]
    HttpVolume(String),
    #[error("{0}")]
    DuplicateStatic(String),
    #[error("multiple [[http-server.openapi]] entries")]
    DuplicateOpenApi,
    #[error("{0}")]
    EndpointModule(String),
    #[error("{0}")]
    EndpointHandler(String),
    #[error("{0}")]
    UnsupportedMethod(String),
    #[error("{0}")]
    EndpointTimeout(String),
    #[error("{0}")]
    EndpointSize(String),
    #[error("{0}")]
    DuplicateRoute(String),
    #[error("{0}")]
    WebsocketModule(String),
    #[error("{0}")]
    WebsocketHandler(String),
    #[error("{0}")]
    WebsocketLimits(String),
    #[error("{0}")]
    DuplicateWebsocket(String),
    #[error("empty http-server.openapi.format")]
    OpenApiFormat,
    #[error("duplicate http-server.openapi.format")]
    DuplicateFormat,
    #[error("{0}")]
    OpenApiConflict(String),
    #[error("{0}")]
    Entrypoint(String),
    #[error("{0}")]
    ModuleDuplicate(String),
    #[error("{0}")]
    GroupDuplicate(String),
    #[error("{0}")]
    Scheduler(String),
    #[error("{0}")]
    Scale(String),
    #[error("{0}")]
    VariableDuplicate(String),
    #[error("{0}")]
    GroupTools(String),
    #[error("ONNX metrics are not available for OpenAI models")]
    OnnxMetrics,
    #[error("api_key must be a string")]
    KeyType,
    #[error("{0}")]
    ModelField(String),
    #[error("api_key is not allowed for onnxruntime")]
    OnnxKey,
    #[error("path must be nonempty")]
    ModelPath,
    #[error("device_id requires provider 'cuda'")]
    ProviderRequired,
    #[error("device_id must be nonnegative")]
    DeviceId,
    #[error("{0}")]
    Provider(String),
    #[error("model id must be nonempty")]
    ModelId,
    #[error("{0}")]
    ModelDuplicate(String),
    #[error("{0}")]
    ModelConfig(String),
    #[error("{0}")]
    PipeSource(String),
    #[error("{0}")]
    DuplicateSource(String),
    #[error("{0}")]
    EmptyDestination(String),
    #[error("{0}")]
    Destination(String),
    #[error("{0}")]
    DuplicateDestination(String),
    #[error("{0}")]
    PipeCycle(String),
    #[error("{0}")]
    ChannelType(String),
    #[error("{0}")]
    SignalConflict(String),
    #[error("{0}")]
    PortRequired(String),
    #[error("{0}")]
    DropCapacity(String),
    #[error("{0}")]
    ChannelDuplicate(String),
    #[error("{0}")]
    SectionMetrics(String),
    #[error("{0}")]
    RuntimeDatabase(String),
    #[error("{0}")]
    Embedding(String),
    #[error("{0}")]
    SignalId(String),
    #[error("{0}")]
    SignalDuplicate(String),
    #[error("{0}")]
    Backend(String),
    #[error("{0}")]
    Pcm(String),
    #[error("{0}")]
    Ports(String),
    #[error("{0}")]
    ResourceKind(String),
    #[error("{0}")]
    UnknownResource(String),
    #[error("{0}")]
    Port(String),
    #[error("{0}")]
    UnknownChannel(String),
    #[error("{0}")]
    GraphDuplicate(String),
    #[error("signal-processor id must be nonempty")]
    ProcessorId,
    #[error("{0}")]
    ProcessorPath(String),
    #[error("{0}")]
    ProcessorDuplicate(String),
    #[error("{0}")]
    ReservedTool(String),
    #[error("{0}")]
    ToolId(String),
    #[error("{0}")]
    DuplicateTool(String),
    #[error("{0}")]
    McpLocal(String),
    #[error("{0}")]
    ToolClient(String),
    #[error("{0}")]
    SchemaMissing(String),
    #[error("{0}")]
    SchemaPath(String),
    #[error("{0}")]
    ToolModule(String),
    #[error("{0}")]
    ToolGroup(String),
    #[error("{0}")]
    ToolScale(String),
    #[error("{0}")]
    ToolCapabilities(String),
    #[error("{0}")]
    ToolTarget(String),
    #[error("unclosed environment variable")]
    VariableUnclosed,
    #[error("invalid environment variable name")]
    VariableName,
    #[error("{0}")]
    VariableMissing(String),
    #[error("{0}")]
    UnknownField(String),
    #[error("{0}")]
    CredentialType(String),
    #[error("{0}")]
    Unit(String),
    #[error("expected a string array")]
    StringArray,
    #[error("{0}")]
    VolumeBackend(String),
    #[error("volume id and path must be nonempty")]
    VolumePath,
    #[error("{0}")]
    VolumeDuplicate(String),
    #[error("missing [logging]")]
    Logging,
    #[error("invalid [logging]")]
    LoggingType,
    #[error("metrics HTTP listener exited unexpectedly")]
    MetricsExit,
    #[error("{0}")]
    SignalPort(String),
    #[error("{0}")]
    Redacted(String),
    #[error("{0}")]
    Syntax(String, #[source] toml::de::Error),

    #[error("{0}: {1}")]
    OpenVolume(String, #[source] Box<volume::Error>),

    #[error("{0}: {1}")]
    BuildClient(String, #[source] Box<http::Error>),

    #[error("{0}: {1}")]
    ClientUrl(String, #[source] Box<http::Error>),

    #[error("{0}: {1}")]
    Client(String, #[source] Box<Error>),

    #[error("{0}: {1}")]
    Headers(String, #[source] Box<http::Error>),

    #[error("{0}: {1}")]
    HttpSection(String, #[source] Box<toml::de::Error>),

    #[error("{0}: {1}")]
    ServerConfig(String, #[source] Box<Error>),

    #[error("{0}: {1}")]
    Expose(String, #[source] Box<Error>),

    #[error("{0}: {1}")]
    McpSchema(String, #[source] Box<runtime::Error>),

    #[error("invalid http-server.static.index")]
    StaticIndex(#[source] Box<volume::Error>),

    #[error("invalid http-server.static.fallback")]
    StaticFallback(#[source] Box<volume::Error>),

    #[error("invalid endpoint method")]
    Method(#[source] Box<http::http::method::InvalidMethod>),

    #[error("{0}: {1}")]
    SchemaFile(String, #[source] Box<Error>),

    #[error("{0}: {1}")]
    McpTool(String, #[source] Box<runtime::Error>),

    #[error("{0}: {1}")]
    Interpolation(String, #[source] Box<Error>),

    #[error("{0}: {1}")]
    Field(String, #[source] Box<Error>),

    #[error("Failed to read configuration file")]
    ReadConfig(#[source] Box<std::io::Error>),

    #[error("metrics HTTP listener")]
    MetricsListener(#[source] Box<http::Error>),

    #[error("{0}: {1}")]
    MetricsBind(String, #[source] Box<http::Error>),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Agent(#[from] agent::Error),
    #[error(transparent)]
    Access(#[from] access::Error),
    #[error(transparent)]
    Volume(#[from] volume::Error),
    #[error(transparent)]
    Http(#[from] http::Error),
    #[error(transparent)]
    Inference(#[from] inference::Error),
    #[error(transparent)]
    Signal(#[from] signal::Error),
    #[error(transparent)]
    Runtime(#[from] runtime::Error),
    #[error(transparent)]
    Join(#[from] tokio::task::JoinError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Toml(#[from] toml::de::Error),
    #[error(transparent)]
    Number(#[from] std::num::ParseIntError),
    #[error(transparent)]
    Float(#[from] std::num::ParseFloatError),
    #[error(transparent)]
    Boolean(#[from] std::str::ParseBoolError),
    #[error(transparent)]
    Ready(#[from] tokio::sync::oneshot::error::RecvError),
}
