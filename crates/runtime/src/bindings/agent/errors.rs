use crate::errors::SporeError;
use agent::registry::errors::{AgentError, Kind};

impl From<AgentError> for SporeError {
    fn from(error: AgentError) -> Self {
        Self {
            class: error.kind.journal_name(),
            code: error.code,
            source: error.source,
            message: error.message,
            retryable: error.retryable,
            details: error.details,
            cause: error.cause.map(|cause| Box::new((*cause).into())),
        }
    }
}

impl From<SporeError> for AgentError {
    fn from(error: SporeError) -> Self {
        Self {
            kind: Kind::from_journal(error.class).unwrap_or(Kind::General),
            code: error.code,
            source: error.source,
            message: error.message,
            retryable: error.retryable,
            details: error.details,
            cause: error.cause.map(|cause| Box::new((*cause).into())),
        }
    }
}

#[test]
fn recovery_preserves_the_error_chain_and_checks_its_classes() -> anyhow::Result<()> {
    let mut error = SporeError::new("ModelError", "MODEL_TIMEOUT", "model", "Timed out");
    error.retryable = true;
    error.cause = Some(Box::new(SporeError::new(
        "TimeoutError",
        "HTTP_TIMEOUT",
        "http",
        "Timeout",
    )));
    let data = serde_json::json!(&error);
    let saved = AgentError::from(error);
    let mut classes = saved.classes();
    assert_eq!(classes, ["ModelTimeoutError", "HttpTimeoutError"]);
    let legacy = ["ModelError".into(), "TimeoutError".into()];
    assert_eq!(AgentError::restore(&data, &legacy)?.classes(), classes);
    assert!(AgentError::restore(&data, &["ModelRunError".into(), classes[1].clone()]).is_err());
    for wrong in ["AccessDeniedError", "ChannelClosedError"] {
        assert!(AgentError::restore(&data, &[wrong.into(), classes[1].clone()]).is_err());
    }
    assert_eq!(serde_json::json!(&saved), data);
    let restored = AgentError::restore(&data, &classes)?;
    assert_eq!(restored.classes(), classes);
    let restored = SporeError::from(restored);
    assert_eq!(restored.class, "ModelError");
    assert_eq!(restored.cause.as_ref().unwrap().class, "TimeoutError");
    assert_eq!(serde_json::json!(restored), data);
    assert!(AgentError::restore(&data, &classes[..1]).is_err());
    classes[1] = "Object".into();
    assert!(AgentError::restore(&data, &classes).is_err());
    Ok(())
}

#[test]
fn shared_code_has_one_class_regardless_of_legacy_subsystem() {
    let data = serde_json::json!(AgentError::new(
        Kind::Tool,
        "DATABASE_TIMEOUT",
        "database",
        "Timeout"
    ));
    for origin in [
        "ToolError",
        "AgentError",
        "SporeError",
        "DatabaseTimeoutError",
    ] {
        let restored = AgentError::restore(&data, &[origin.into()]).unwrap();
        assert_eq!(restored.kind, Kind::Database);
        assert_eq!(restored.classes(), ["DatabaseTimeoutError"]);
    }
}
