pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    FrameSize(#[from] std::num::TryFromIntError),
    #[error("RTSP frame reader stopped")]
    FrameReader,
    #[error("RTSP diagnostic reader stopped")]
    DiagnosticReader,
    #[error("RTSP authentication or authorization failed")]
    Authorization,
    #[error("unsupported or invalid RTSP video format")]
    VideoFormat,
    #[error("expected a video file")]
    NotFile,
    #[error("invalid FFmpeg frame signature")]
    Signature,
    #[error("missing FFmpeg frame dimensions")]
    Dimensions,
    #[error("expected 8-bit FFmpeg frame")]
    BitDepth,
    #[error("RGB24 frame exceeds address space")]
    Overflow,
    #[error("empty FFmpeg frame")]
    EmptyFrame,
    #[error("media operation cancelled")]
    Cancelled,
    #[error("RTSP frame too large")]
    FrameTooLarge,
    #[error("record output already exists")]
    OutputExists,
    #[error("missing output directory")]
    Directory,
    #[error("missing FFmpeg encoder stdin")]
    Stdin,
    #[error("frame rate must be 1..=1000 fps")]
    FrameRate,
    #[error("expected output file name")]
    Filename,
    #[error("record: recorder closed")]
    Closed,
    #[error("record: frame dimensions changed")]
    FrameChanged,
    #[error("RTSP reconnect budget exhausted (25s): {0}")]
    Reconnect(&'static str),
    #[error("read RTSP frame")]
    ReadFrame(#[source] Box<Error>),
    #[error(transparent)]
    Previous(std::sync::Arc<Error>),
    #[error("decode video input: FFmpeg exited with {0}")]
    DecoderExit(std::process::ExitStatus),
    #[error("finalize recording: FFmpeg exited with {0}")]
    EncoderExit(std::process::ExitStatus),
    #[error("start RTSP decoder")]
    StartRtsp(#[source] std::io::Error),
    #[error("resolve video input")]
    Resolve(#[source] std::io::Error),
    #[error("start FFmpeg file decoder")]
    StartDecoder(#[source] std::io::Error),
    #[error("wait for FFmpeg file decoder")]
    WaitDecoder(#[source] std::io::Error),
    #[error("allocate RGB24 frame")]
    Allocation(#[source] std::collections::TryReserveError),
    #[error("incomplete RGB24 frame")]
    IncompleteFrame(#[source] std::io::Error),
    #[error("RTSP frame width exceeds IVF limit")]
    Width(#[source] std::num::TryFromIntError),
    #[error("RTSP frame height exceeds IVF limit")]
    Height(#[source] std::num::TryFromIntError),
    #[error("create recording in output directory")]
    CreateRecording(#[source] std::io::Error),
    #[error("start FFmpeg encoder")]
    StartEncoder(#[source] std::io::Error),
    #[error("send RGB24 frame to FFmpeg")]
    SendFrame(#[source] Box<Error>),
    #[error("wait for FFmpeg file encoder")]
    WaitEncoder(#[source] std::io::Error),
    #[error("publish completed recording")]
    Publish(#[source] std::io::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Image(#[from] image::Error),
    #[error(transparent)]
    Dimension(#[from] std::num::ParseIntError),
}
