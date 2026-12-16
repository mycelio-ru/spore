//! Local ONNX inference with CPU-resident Spore tensors.

mod model;
mod onnx;

pub use model::{Model, ModelProvider};
pub use onnx::library::shutdown;
