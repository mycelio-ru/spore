pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("unexpected ALSA mode: format {0}, {1} ch, {2} Hz")]
    UnexpectedMode(i32, u32, u32),
    #[error("invalid ALSA period")]
    InvalidPeriod,
    #[error("expected whole PCM frames")]
    PartialFrame,
    #[error("invalid ALSA read count")]
    ReadCount,
    #[error("invalid ALSA write count")]
    WriteCount,
    #[error("audio device '{0}' is busy")]
    Busy(String),
    #[error("invalid PCM mode")]
    InvalidMode,
    #[error(transparent)]
    Library(#[from] native_api::Error),
    #[error(transparent)]
    DeviceName(#[from] std::ffi::NulError),
    #[error(transparent)]
    Count(#[from] std::num::TryFromIntError),
    #[error("PCM frame too large")]
    FrameTooLarge,
    #[error("ALSA: {0}")]
    Alsa(String),
}
