pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("frame dimensions must be positive")]
    EmptyFrame,
    #[error("expected packed HWC RGB8")]
    Layout,
    #[error("frame dimensions exceed u32")]
    DimensionsOverflow,
    #[error("expected three RGB channels")]
    Channels,
    #[error("crop outside image")]
    CropBounds,
    #[error("invalid pixel length for {width}x{height} RGB8 frame")]
    PixelCount {
        width: u32,
        height: u32,
        #[source]
        source: ndarray::ShapeError,
    },
    #[error(transparent)]
    Allocation(#[from] std::collections::TryReserveError),
    #[error(transparent)]
    Codec(#[from] image_codec::ImageError),
}
