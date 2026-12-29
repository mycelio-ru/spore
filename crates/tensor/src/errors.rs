use std::collections::TryReserveError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TensorError {
    #[error("tensor shape exceeds addressable storage")]
    ShapeOverflow,
    #[error("shape requires {expected} elements, received {actual}")]
    LengthMismatch { expected: usize, actual: usize },
    #[error("expected {expected} axis arguments, received {actual}")]
    RankMismatch { expected: usize, actual: usize },
    #[error("slice {start}..{end} is invalid for axis {axis} of length {len}")]
    InvalidRange {
        axis: usize,
        start: usize,
        end: usize,
        len: usize,
    },
    #[error("axes must be a permutation of the input axes")]
    InvalidPermutation,
    #[error("cannot allocate tensor storage")]
    Allocation(#[from] TryReserveError),
}
