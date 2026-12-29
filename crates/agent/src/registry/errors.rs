use crate::memory::MemoryError;
use std::borrow::Cow;

mod classes;
pub use classes::CLASSES;

pub fn class_for(code: &str) -> Option<(&'static str, Kind)> {
    CLASSES
        .iter()
        .find(|(key, _, _)| *key == code)
        .map(|&(_, name, kind)| (name, kind))
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, thiserror::Error)]
#[error("{kind} [{code}]: {message}")]
pub struct AgentError {
    #[serde(skip)]
    pub kind: Kind,
    pub code: Cow<'static, str>,
    pub source: Cow<'static, str>,
    pub message: String,
    pub retryable: bool,
    pub details: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[source]
    pub cause: Option<Box<Self>>,
}

impl AgentError {
    pub fn new(
        kind: Kind,
        code: impl Into<Cow<'static, str>>,
        source: &'static str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            code: code.into(),
            source: source.into(),
            message: message.into(),
            retryable: false,
            details: serde_json::json!({}),
            cause: None,
        }
    }

    pub fn classes(&self) -> Vec<String> {
        std::iter::successors(Some(self), |e| e.cause.as_deref())
            .map(|e| {
                class_for(&e.code)
                    .map_or(e.kind.journal_name(), |(name, _)| name)
                    .to_owned()
            })
            .collect()
    }

    pub fn restore(data: &serde_json::Value, classes: &[String]) -> Result<Self, RestoreError> {
        let mut error: Self = serde_json::from_value(data.clone())?;
        let mut current = Some(&mut error);
        for name in classes {
            let item = current.ok_or(RestoreError::UnexpectedClass)?;
            if item.code.is_empty() || item.source.is_empty() {
                return Err(RestoreError::InvalidPayload);
            }
            // Old journals recorded the originating subsystem, even for shared codes.
            item.kind = match (class_for(&item.code), Kind::from_journal(name)) {
                (Some((class, kind)), legacy) if class == name => legacy.unwrap_or(kind),
                (_, Some(Kind::Denied | Kind::ChannelClosed)) => {
                    return Err(RestoreError::InvalidClass);
                }
                (Some((_, kind)), Some(_)) => kind,
                (None, Some(kind)) => kind,
                _ => return Err(RestoreError::InvalidClass),
            };
            current = item.cause.as_deref_mut();
        }
        if current.is_some() {
            return Err(RestoreError::MissingClass);
        }
        Ok(error)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RestoreError {
    #[error(transparent)]
    Decode(#[from] serde_json::Error),
    #[error("unexpected error class")]
    UnexpectedClass,
    #[error("missing error class")]
    MissingClass,
    #[error("invalid error class")]
    InvalidClass,
    #[error("invalid task error")]
    InvalidPayload,
}

// These identifiers are persisted separately from the error payload in existing journals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    General,
    Agent,
    Tool,
    Model,
    Timeout,
    Denied,
    ChannelClosed,
    Memory,
    Database,
    Js,
    A2a,
    Artifact,
    Recovery,
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.journal_name())
    }
}

impl Kind {
    pub fn journal_name(self) -> &'static str {
        match self {
            Self::General => "SporeError",
            Self::Agent => "AgentError",
            Self::Tool => "ToolError",
            Self::Model => "ModelError",
            Self::Timeout => "TimeoutError",
            Self::Denied => "AccessDeniedError",
            Self::Memory => "MemoryError",
            Self::Database => "DatabaseError",
            Self::Js => "JsError",
            Self::A2a => "A2AError",
            Self::Artifact => "ArtifactError",
            Self::Recovery => "RecoveryError",
            Self::ChannelClosed => "ChannelClosedError",
        }
    }

    pub fn from_journal(value: &str) -> Option<Self> {
        [
            Self::General,
            Self::Agent,
            Self::Tool,
            Self::Model,
            Self::Timeout,
            Self::Denied,
            Self::ChannelClosed,
        ]
        .into_iter()
        .find(|k| k.journal_name() == value)
    }
}

pub fn denied() -> AgentError {
    AgentError::new(Kind::Denied, "ACCESS_DENIED", "access", "Access denied")
}

impl From<MemoryError> for AgentError {
    fn from(error: MemoryError) -> Self {
        use MemoryError::*;
        let code = match &error {
            Denied => return denied(),
            Model { code, .. } => {
                return Self::new(Kind::Model, *code, "model", error.to_string());
            }
            Missing => "MEMORY_ENTRY_NOT_FOUND",
            Conflict => "MEMORY_VERSION_CONFLICT",
            Pinned | LocalPinned => "MEMORY_ENTRY_PINNED",
            MissingRelation | LocalMissingRelation => "MEMORY_RELATION_NOT_FOUND",
            Cycle | LocalCycle => "MEMORY_RELATION_CYCLE",
            EntryLimit | LocalLimit => "MEMORY_ENTRY_LIMIT",
            EntryTooLarge => "MEMORY_ENTRY_TOO_LARGE",
            StorageLimit => "MEMORY_STORAGE_LIMIT",
            LocalLink => "MEMORY_LOCAL_LINK_UNSUPPORTED",
            Timeout => "DATABASE_TIMEOUT",
            Unavailable => "DATABASE_UNAVAILABLE",
            Read => "DATABASE_READ_FAILED",
            Write => "DATABASE_WRITE_FAILED",
            OutcomeUnknown => "DATABASE_OUTCOME_UNKNOWN",
        };
        match error {
            Timeout | Unavailable | Read | Write | OutcomeUnknown => {
                Self::new(Kind::General, code, "database", "Memory operation failed")
            }
            LocalLink | LocalLimit | LocalPinned | LocalMissingRelation | LocalCycle => {
                Self::new(Kind::General, code, "memory", code)
            }
            _ => Self::new(Kind::General, code, "memory", error.to_string()),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error("{0}")]
    Type(String),
    #[error("{0}")]
    Reference(&'static str),
    #[error(transparent)]
    Agent(#[from] AgentError),
}

#[derive(Debug, thiserror::Error)]
pub enum RegistrationError {
    #[error("missing registration")]
    Missing,
    #[error("access denied")]
    Denied,
}

#[derive(Debug, thiserror::Error, Clone, Copy)]
pub(crate) enum ExtractionError {
    #[error("DATABASE_READ_FAILED")]
    Read,
    #[error("MEMORY_EXTRACTION_SKIPPED")]
    Skipped,
    #[error("MEMORY_EXTRACTION_TIMEOUT")]
    Timeout,
    #[error("ACCESS_DENIED")]
    Denied,
    #[error("TOKEN_LIMIT")]
    Limit,
    #[error("MODEL_INVALID_REQUEST")]
    Request,
    #[error("MODEL_INVALID_RESPONSE")]
    Response,
    #[error("MODEL_INVALID_JSON")]
    Json,
    #[error("MEMORY_INVALID_SOURCE")]
    Source,
    #[error("{0}")]
    Model(&'static str),
}
