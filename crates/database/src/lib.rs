//! External SurrealDB sessions and native query parameters.

mod database;
mod errors;
pub mod params;
mod retry;

pub use database::{Database, Timeouts, connect};
pub use errors::{ConfirmationError, Error, OpenError};
pub use retry::ReadRetry;
pub use surrealdb::{
    self,
    types::{Object, Value},
};
