#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    #[error("Access denied")]
    Denied,
    #[error("Unknown memory entry")]
    Missing,
    #[error("Memory entry has changed. Read the current version before retrying.")]
    Conflict,
    #[error("Cannot delete a pinned entry")]
    Pinned,
    #[error("Unknown memory relation or endpoint")]
    MissingRelation,
    #[error("A supersedes relation cannot form a cycle")]
    Cycle,
    #[error("Memory quota exceeded")]
    EntryLimit,
    #[error("Memory quota exceeded")]
    EntryTooLarge,
    #[error("Memory quota exceeded")]
    StorageLimit,
    #[error("Local memory does not support links")]
    LocalLink,
    #[error("Local memory quota exceeded")]
    LocalLimit,
    #[error("Cannot delete a pinned local entry")]
    LocalPinned,
    #[error("Unknown local memory relation or endpoint")]
    LocalMissingRelation,
    #[error("A local supersedes relation cannot form a cycle")]
    LocalCycle,
    #[error("Memory read timed out")]
    Timeout,
    #[error("Memory database unavailable")]
    Unavailable,
    #[error("Memory read failed")]
    Read,
    #[error("Memory write failed")]
    Write,
    #[error("Memory transaction outcome unknown")]
    OutcomeUnknown,
    #[error("model '{id}': {code}")]
    Model { id: String, code: &'static str },
}
