pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    ControlDisconnected(#[from] std::sync::mpsc::RecvError),
    #[error("unsupported PCM layout")]
    PcmLayout,
    #[error("unsupported PCM format")]
    PcmFormat,
    #[error("invalid PCM sample rate")]
    SampleRate,
    #[error("missing PCM frame size")]
    FrameSize,
    #[error("{0}")]
    AlsaStatus(String),
    #[error("incompatible PCM scale")]
    PcmScale,
    #[error("audio output cannot capture")]
    OutputCapture,
    #[error("invalid device binding")]
    DeviceBinding,
    #[error("{0}")]
    CaptureBlock(String),
    #[error("{0}")]
    Publish(String),
    #[error("expected a .sigmf-meta path")]
    MetaPath,
    #[error("expected SigMF v1 core recording")]
    Recording,
    #[error("expected one I/Q channel and a positive sample rate")]
    Channels,
    #[error("expected a contiguous .sigmf-data file with zero offset")]
    Contiguous,
    #[error("expected one SigMF capture")]
    CaptureCount,
    #[error("expected a capture starting at zero without headers")]
    CaptureStart,
    #[error("{0}")]
    Datatype(String),
    #[error("SigMF zero_code and positive full_scale must be specified together")]
    Calibration,
    #[error("{0}")]
    BlockFrames(String),
    #[error("incompatible SigMF capture mode")]
    CaptureMode,
    #[error("{0}")]
    RegularFile(String),
    #[error("{0}")]
    SamplePairs(String),
    #[error("{0}")]
    SoapyOption(String),
    #[error("call setCenterFrequency before starting RX")]
    RxFrequency,
    #[error("TX requires a calibrated CS8 source")]
    TxSource,
    #[error("no USB access for HackRF")]
    Usb,
    #[error("{0}")]
    OpenRadio(String),
    #[error("SoapySDR device already owned by another signal-device")]
    DeviceOwned,
    #[error("{0}")]
    RadioOperation(String),
    #[error("{0}")]
    ChannelsUnavailable(String),
    #[error("{0}")]
    NativeFormat(String),
    #[error("{0}")]
    SampleFormat(String),
    #[error("invalid CS8 full scale")]
    Scale,
    #[error("{0}")]
    SampleRates(String),
    #[error("{0}")]
    Center(String),
    #[error("{0}")]
    Rate(String),
    #[error("{0}")]
    IncompatibleRate(String),
    #[error("{0}")]
    TxCenter(String),
    #[error("{0}")]
    TxGain(String),
    #[error("{0}")]
    Setup(String),
    #[error("{0}")]
    Mtu(String),
    #[error("TX input timed out for 2 s")]
    TxInputTimeout,
    #[error("{0}")]
    TxStatus(String),
    #[error("{0}")]
    Discontinuity(String),
    #[error("SoapySDR TX timed out for 2 s")]
    TxTimeout,
    #[error("{0}")]
    WriteStream(String),
    #[error("{0}")]
    WriteCount(String),
    #[error("{0}")]
    ReadStream(String),
    #[error("SoapySDR RX timed out for 2 s")]
    RxTimeout,
    #[error("{0}")]
    FullScale(String),
    #[error("device reported no sample rates")]
    NoRates,
    #[error("{0}")]
    UnavailableRate(String),
    #[error("{0}")]
    NoStart(String),
    #[error("invalid center frequency")]
    Frequency,
    #[error("stop all graphs using this device before retuning")]
    Running,
    #[error("center frequency is fixed or unavailable")]
    FixedCenter,
    #[error("{0}")]
    UnknownGraphId(String),
    #[error("{0}")]
    TxPort(String),
    #[error("expected positive TX frequency in Hz")]
    TxFrequency,
    #[error("PTT already released")]
    PttReleased,
    #[error("PTT already active")]
    PttActive,
    #[error("cannot interrupt a shared RX device")]
    SharedRx,
    #[error("PTT released during startup")]
    StartupRelease,
    #[error("signal graph controller stopping")]
    Stopping,
    #[error("unknown graph")]
    UnknownGraph,
    #[error("TX requires explicit SignalDevice.ptt(graph, hz)")]
    ExplicitPtt,
    #[error("{0}")]
    PortConflict(String),
    #[error("{0}")]
    RequiredPorts(String),
    #[error("{0}")]
    NoAdapter(String),
    #[error("graph generation exhausted")]
    Generation,
    #[error("missing stream for active processor")]
    StreamMissing,
    #[error("{0}")]
    ModeMismatch(String),
    #[error("{0}")]
    Ended(String),
    #[error("{0}")]
    Capture(String),
    #[error("{0}: {1}")]
    IncompatibleMode(String, #[source] Box<Error>),
    #[error("{0}")]
    ActualMode(String),
    #[error("{0}")]
    StreamBusy(String),
    #[error("{0}")]
    NoMode(String),
    #[error("{0}")]
    PortMissing(String),
    #[error("read-only variable")]
    ReadOnly,
    #[error("{0}")]
    SigmfReadOnly(String),
    #[error("{0}")]
    Mono(String),
    #[error("PTT requires one transmitter per graph")]
    Transmitter,
    #[error("{0}")]
    Duplex(String),
    #[error("{0}")]
    PipeSource(String),
    #[error("{0}")]
    Producers(String),
    #[error("{0}")]
    MissingProducer(String),
    #[error("stream pipe has a branch without a producer")]
    StreamBranch,
    #[error("{0}")]
    Cycle(String),
    #[error("sample pool capacity overflow")]
    PoolOverflow,
    #[error("{0}")]
    Binding(String),
    #[error("DSP set cancelled by stop")]
    SetCancelled,
    #[error("expected a boolean, integer, finite float or string")]
    ValueType,
    #[error("{0}")]
    TypeMismatch(String),
    #[error("invalid boolean")]
    Boolean,
    #[error("non-finite float")]
    Finite,
    #[error("{0}")]
    UnknownType(String),
    #[error("value below minimum")]
    Minimum,
    #[error("value above maximum")]
    Maximum,
    #[error("value outside allowed list")]
    Allowed,
    #[error("{0}")]
    Array(String),
    #[error("array too large")]
    ArraySize,
    #[error("null string")]
    NullString,
    #[error("empty name")]
    EmptyName,
    #[error("{0}")]
    PropertyType(String),
    #[error("{0}")]
    Flags(String),
    #[error("{0}")]
    VariableAccess(String),
    #[error("default requires an optional parameter")]
    Optional,
    #[error("bounds require numeric type")]
    Numeric,
    #[error("misaligned value")]
    Alignment,
    #[error("minimum exceeds maximum")]
    Bounds,
    #[error("duplicate allowed value")]
    DuplicateValue,
    #[error("{0}")]
    DuplicateProperty(String),
    #[error("{0}")]
    DuplicatePort(String),
    #[error("{0}")]
    PortKind(String),
    #[error("{0}")]
    PortCount(String),
    #[error("{0}")]
    PortFormat(String),
    #[error("{0}")]
    Amplitude(String),
    #[error("invalid descriptor pointer")]
    Descriptor,
    #[error("{0}")]
    DescriptorSize(String),
    #[error("port name shared by input and output")]
    SharedName,
    #[error("{0}")]
    RequiredPort(String),
    #[error("{0}")]
    Direction(String),
    #[error("{0}")]
    PortMode(String),
    #[error("{0}")]
    UnknownPorts(String),
    #[error("init returned an invalid table")]
    InvalidTable,
    #[error("{0}")]
    Version(String),
    #[error("{0}")]
    ApiSize(String),
    #[error("incomplete DSP lifecycle table")]
    Lifecycle,
    #[error("{0}")]
    GetRequired(String),
    #[error("{0}")]
    SetRequired(String),
    #[error("{0}")]
    FrequencyParameter(String),
    #[error("{0}")]
    ParameterRequired(String),
    #[error("{0}")]
    UnknownParameter(String),
    #[error("create returned success with a null instance")]
    NullInstance,
    #[error("{0}")]
    Status(String),
    #[error("{0}")]
    ProcessorFailure(String),
    #[error("unknown variable")]
    Variable,
    #[error("write-only variable")]
    WriteOnly,
    #[error("stream must control queue closure")]
    QueueClosure,
    #[error("center frequency requires an I/Q stream and a finite value")]
    CenterMode,
    #[error("device stopped before startup")]
    DeviceStopped,
    #[error("stopped outside the graph")]
    Stopped,
    #[error(transparent)]
    Worker(std::sync::Arc<Error>),
    #[error("{0}")]
    Diagnostic(String),
    #[error("{0} disconnected")]
    Disconnected(String),
    #[error("{0}: {1}")]
    Resource(String, #[source] std::sync::Arc<Error>),
    #[error("stream ended with status {0}")]
    StreamStatus(signal_processor_abi::SporeStatus),
    #[error("RX restart '{0}' failed: {1}")]
    RestartRx(String, #[source] Box<Error>),
    #[error("{}", .0.iter().map(ToString::to_string).collect::<Vec<_>>().join("; "))]
    Shutdown(Vec<std::sync::Arc<Error>>),
    #[error("{0}: {1}")]
    Rollback(String, #[source] Box<Error>),
    #[error("unsupported frame layout or format")]
    UnsupportedLayout,
    #[error("invalid actual sample mode")]
    ActualSampleMode,
    #[error("empty block pool")]
    EmptyPool,
    #[error("block too large")]
    BlockSize,
    #[error("pool too large")]
    PoolSize(#[source] std::collections::TryReserveError),
    #[error("block too large")]
    BlockAllocation(#[source] std::collections::TryReserveError),

    #[error("{0}: {1}")]
    AudioDevice(String, #[source] Box<Error>),

    #[error("SigMF options")]
    SigmfOptions(#[source] Box<toml::de::Error>),

    #[error("{0}: {1}")]
    SigmfFile(String, #[source] Box<Error>),

    #[error("{0}: {1}")]
    RadioStatus(String, #[source] Box<Error>),

    #[error("{0}: {1}")]
    Device(String, #[source] Box<Error>),

    #[error("{0}: {1}")]
    Graph(String, #[source] Box<Error>),

    #[error("graph controller stopped")]
    Completion(#[source] Box<tokio::sync::watch::error::RecvError>),
    #[error("graph controller stopped")]
    Controller(#[source] Box<tokio::sync::oneshot::error::RecvError>),

    #[error("{0}: {1}")]
    Request(String, #[source] Box<Error>),

    #[error("DSP control worker stopped")]
    Control(#[source] Box<tokio::sync::oneshot::error::RecvError>),

    #[error("invalid UTF-8 string")]
    Utf8(#[source] Box<std::str::Utf8Error>),

    #[error("invalid allowed value")]
    AllowedValue(#[source] Box<Error>),

    #[error("default")]
    DefaultValue(#[source] Box<Error>),

    #[error("{0}: {1}")]
    Property(String, #[source] Box<Error>),

    #[error("missing DSP entry point init")]
    EntryPoint(#[source] Box<libloading::Error>),

    #[error("{0}: {1}")]
    Parameter(String, #[source] Box<Error>),

    #[error("create")]
    Create(#[source] Box<Error>),

    #[error("{0}: {1}")]
    Processor(String, #[source] Box<Error>),

    #[error("{0}: {1}")]
    Bindings(String, #[source] Box<Error>),

    #[error("{0}: {1}")]
    Start(String, #[source] Box<Error>),

    #[error("{0}: {1}")]
    Get(String, #[source] Box<Error>),

    #[error("{0}: {1}")]
    Set(String, #[source] Box<Error>),

    #[error("{0}: {1}")]
    Plugin(String, #[source] Box<Error>),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Library(#[from] libloading::Error),
    #[error(transparent)]
    Driver(#[from] native_api::Error),
    #[error(transparent)]
    Audio(#[from] audio::Error),
    #[error(transparent)]
    Task(#[from] tokio::task::JoinError),
    #[error(transparent)]
    Encoding(#[from] std::str::Utf8Error),
    #[error(transparent)]
    CString(#[from] std::ffi::NulError),
    #[error(transparent)]
    Range(#[from] std::num::TryFromIntError),
}
