pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Database(#[from] database::Error),
    #[error(transparent)]
    Http(#[from] http::Error),
    #[error(transparent)]
    Worker(#[from] std::sync::mpsc::RecvError),
    #[error("database schema is newer than this runtime")]
    SchemaNewer,
    #[error("invalid migration history")]
    MigrationHistory,
    #[error("{0}")]
    MigrationVersion(String),
    #[error("{0}")]
    MigrationChecksum(String),
    #[error("cannot read migration history")]
    MigrationRead,
    #[error("{0}")]
    Migration(String),
    #[error("endpoint credentials must be configured using username and password")]
    EndpointCredentials,
    #[error("runtime.database: {0}")]
    SystemConnection(&'static str),
    #[error("{0}")]
    Embedded(String),
    #[error("[[memory]] requires [runtime.database]")]
    MemoryDatabase,
    #[error("{0}")]
    MemoryId(String),
    #[error("{0}")]
    DuplicateMemory(String),
    #[error("{0}")]
    MemoryLimit(String),
    #[error("{0}")]
    ExtractionModel(String),
    #[error("{0}")]
    ExtractionChat(String),
    #[error("{0}")]
    ExtractionTrigger(String),
    #[error("{0}")]
    MemoryUnknown(String),
    #[error("{0}")]
    MemoryDuplicate(String),
    #[error("{0}")]
    MemoryAccess(String),
    #[error("{0}")]
    RemoteClient(String),
    #[error("conflicting artifact task")]
    ArtifactTask,
    #[error("{0}")]
    MissingIndex(String),
    #[error("{0}")]
    ArtifactIndexInvalid(String),
    #[error("invalid artifact context")]
    InvalidContext,
    #[error("invalid artifact version")]
    ArtifactVersion,
    #[error("artifact size mismatch")]
    ArtifactSize,
    #[error("artifact quota overflow")]
    QuotaOverflow,
    #[error("invalid version counter")]
    VersionCounter,
    #[error("missing artifact volume")]
    ArtifactVolume,
    #[error("artifact index conflict")]
    ArtifactIndex,
    #[error("missing committed artifact")]
    CommittedArtifact,
    #[error("missing artifact initiator")]
    ArtifactInitiator,
    #[error("invalid committed artifact metadata")]
    ArtifactMetadata,
    #[error("artifact context conflict")]
    ArtifactContext,
    #[error("artifact version conflict")]
    ArtifactConflict,
    #[error("missing forwarded question")]
    ForwardedQuestion,
    #[error("missing input source")]
    InputSource,
    #[error("missing input source task")]
    SourceTask,
    #[error("invalid input source task")]
    InvalidSourceTask,
    #[error("missing input source event")]
    SourceEvent,
    #[error("mismatched forwarded question")]
    QuestionMismatch,
    #[error("missing child question")]
    ChildQuestion,
    #[error("missing approval")]
    Approval,
    #[error("inconsistent approval decision")]
    ApprovalDecision,
    #[error("missing continuation")]
    Continuation,
    #[error("invalid continuation status")]
    ContinuationStatus,
    #[error("missing approved call")]
    ApprovedCall,
    #[error("invalid approval checkpoint")]
    ApprovalCheckpoint,
    #[error("invalid forwarded input")]
    ForwardedInput,
    #[error("missing pending tool")]
    PendingTool,
    #[error("missing wait deadline")]
    WaitDeadline,
    #[error("invalid wait deadline")]
    InvalidDeadline,
    #[error("missing pending tool call")]
    PendingCall,
    #[error("missing tool name")]
    ToolName,
    #[error("missing call ID")]
    CallId,
    #[error("invalid pending tool")]
    InvalidTool,
    #[error("invalid pending input observer")]
    InputObserver,
    #[error("missing input request")]
    InputRequest,
    #[error("mismatched input call")]
    InputMismatch,
    #[error("missing tool approval")]
    ToolApproval,
    #[error("mismatched approved call")]
    ApprovedMismatch,
    #[error("missing input observer")]
    MissingObserver,
    #[error("{0}")]
    RestoredAgents(String),
    #[error("{0}")]
    AgentDisposal(String),
    #[error("occupied temporary agent ID")]
    OccupiedId,
    #[error("invalid builder fork ID")]
    ForkId,
    #[error("invalid temporary agent ID")]
    TemporaryId,
    #[error("invalid artifact sequence")]
    ArtifactSequence,
    #[error("conflicting queue context")]
    QueueContext,
    #[error("runtime.database: agent registration not confirmed")]
    RegistrationUnconfirmed,
    #[error("runtime.database: agent registration failed")]
    Registration,
    #[error("missing model calls")]
    ModelCalls,
    #[error("inconsistent tool results")]
    ToolResults,
    #[error("missing input call")]
    InputCall,
    #[error("invalid input call")]
    InvalidCall,
    #[error("invalid pending call count")]
    PendingCount,
    #[error("missing A2A root")]
    A2aRoot,
    #[error("unstable A2A initiator")]
    A2aInitiator,
    #[error("recovery database worker stopped")]
    RecoveryWorker,
    #[error("{0}")]
    RecoveryQuery(String),
    #[error("invalid recovery database response")]
    RecoveryResponse,
    #[error("invalid recovery key")]
    RecoveryKey,
    #[error("invalid recovery path")]
    RecoveryPath,
    #[error("recovery checkpoint disappeared")]
    RecoveryDisappeared,
    #[error("invalid recovery record")]
    RecoveryRecord,
    #[error("invalid recovery fields")]
    RecoveryFields,
    #[error("unconfirmed recovery write")]
    RecoveryWrite,
    #[error("unconfirmed recovery deletion")]
    RecoveryDelete,
    #[error("invalid A2A checkpoint")]
    A2aCheckpoint,
    #[error("invalid A2A cancellation status")]
    CancellationStatus,
    #[error("missing journal selection")]
    JournalSelection,
    #[error("invalid retired A2A task")]
    RetiredTask,
    #[error("duplicate retired A2A message")]
    DuplicateMessage,
    #[error("missing interrupted task")]
    InterruptedTask,
    #[error("{0}")]
    ToolJournal(String),
    #[error("wrong recovery journal owner")]
    Owner,
    #[error("conflicting task identity")]
    TaskIdentity,
    #[error("conflicting temporary agent identity")]
    TemporaryConflict,
    #[error("temporary owner conflicts with configured agent")]
    OwnerConflict,
    #[error("invalid task identity")]
    InvalidTask,
    #[error("invalid task events")]
    TaskEvents,
    #[error("conflicting task context")]
    TaskContext,
    #[error("missing parent task")]
    ParentTask,
    #[error("invalid inherited task policy")]
    TaskPolicy,
    #[error("missing fork executor")]
    ForkExecutor,
    #[error("invalid submission sequence")]
    Submission,
    #[error("invalid A2A message in tool journal")]
    Message,
    #[error("missing A2A message owner")]
    MessageOwner,
    #[error("invalid A2A client context")]
    ClientContext,
    #[error("invalid A2A output modes")]
    OutputModes,
    #[error("invalid A2A uploads")]
    Uploads,
    #[error("missing task status")]
    TaskStatus,
    #[error("missing task failure")]
    TaskFailure,
    #[error("invalid terminal task events")]
    TerminalEvents,
    #[error("invalid terminal task status")]
    TerminalStatus,
    #[error("missing cancellation")]
    Cancellation,
    #[error("missing final")]
    MissingFinal,
    #[error("invalid final")]
    InvalidFinal,
    #[error("missing final content")]
    FinalContent,
    #[error("missing checkpoint payload")]
    CheckpointPayload,
    #[error("invalid tool checkpoint")]
    ToolCheckpoint,
    #[error("invalid pending final reply")]
    PendingFinal,
    #[error("{0}")]
    TokenCounting(String),
    #[error("{0}")]
    StartDenied(String),
    #[error("conflicting builder records")]
    BuilderRecords,
    #[error("unstable initiator")]
    Initiator,
    #[error("{0}")]
    Schema(String),
    #[error("{0}")]
    UnknownTool(String),
    #[error("{0}")]
    DuplicateTool(String),
    #[error("endpoint must be an absolute WebSocket or HTTP URL with a host")]
    Endpoint,
    #[error("runtime.database: {0}")]
    MigrationFailed(#[source] Box<Error>),
    #[error("read artifact index for '{0}'")]
    ReadIndex(String, #[source] volume::Error),

    #[error("open database '{0}': {1}")]
    DatabaseOpen(String, &'static str),

    #[error("register configured memory")]
    RegisterMemory(#[source] Box<database::Error>),

    #[error("{0}: {1}")]
    DecodeArtifact(String, #[source] Box<serde_json::Error>),

    #[error("{0}: {1}")]
    RestoreArtifact(String, #[source] Box<Error>),

    #[error("invalid committed artifact")]
    CommittedVersion,

    #[error("{0}: {1}")]
    RecoveryOpen(String, #[source] Box<std::sync::mpsc::RecvError>),

    #[error("{0}: {1}")]
    DecodeJournal(String, #[source] Box<serde_json::Error>),

    #[error("{0}")]
    ContextWindow(String),

    #[error("{0}: {1}")]
    ToolSupport(String, #[source] Box<inference::Error>),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Volume(#[from] volume::Error),
    #[error(transparent)]
    Join(#[from] tokio::task::JoinError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Restore(#[from] crate::registry::errors::RestoreError),
    #[error(transparent)]
    Agent(Box<crate::registry::errors::AgentError>),
}

impl From<crate::registry::errors::AgentError> for Error {
    fn from(error: crate::registry::errors::AgentError) -> Self {
        Self::Agent(Box::new(error))
    }
}
