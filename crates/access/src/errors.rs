pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("expected exact access id, got '{0}'")]
    InvalidId(String),
    #[error("unknown {0} '{1}' in access rule")]
    UnknownResource(&'static str, String),
    #[error("empty actions for {0}:{1}")]
    EmptyActions(&'static str, String),
    #[error("invalid action '{0}' for {1}")]
    Action(String, String),
    #[error("duplicate role '{0}'")]
    DuplicateRole(String),
    #[error("duplicate principal '{0}'")]
    DuplicatePrincipal(String),
    #[error("revocation requires strict access mode")]
    StrictModeRequired,
    #[error("recursive hook {0} {1}.{2}")]
    RecursiveHook(&'static str, String, String),
    #[error("hook nesting exceeds {0} levels")]
    HookDepth(usize),
    #[error("unknown role '{0}'")]
    UnknownRole(String),
    #[error("unknown access subject '{0}'")]
    UnknownSubject(String),
    #[error("expected resource type and id")]
    InvalidResource,
}
