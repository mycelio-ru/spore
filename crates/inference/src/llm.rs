mod chat;
mod contract;
mod embeddings;
mod errors;
mod message;
mod model;
mod stream;

pub use contract::{name as function_name, schema as compile_schema};
pub use errors::ChatError;
pub use message::{Message, Part, ToolCall};
pub use model::*;
