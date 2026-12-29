//! Immutable, shared CPU tensors with dynamic rank. Dense constructors use C order.

mod errors;
mod tensor;

pub use errors::TensorError;
pub use tensor::{DType, Tensor, TensorData};
