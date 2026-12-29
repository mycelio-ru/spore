pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("region outside image")]
    Bounds,
    #[error("rectangle exceeds drawing range")]
    DrawingRange,
    #[error(transparent)]
    Image(#[from] image::Error),
    #[error(transparent)]
    Coordinate(#[from] std::num::TryFromIntError),
}
