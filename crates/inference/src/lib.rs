//! Local ONNX inference and remote language models.

pub mod errors;
pub mod llm;
mod model;
mod onnx;

pub use model::{Model, ModelProvider};
pub use onnx::library::shutdown;

pub use errors::{Error, Result};
