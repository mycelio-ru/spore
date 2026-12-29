use crate::{errors::SporeError, memory::MemoryError};
use agent::registry::errors::AgentError;

impl From<MemoryError> for SporeError {
    fn from(error: MemoryError) -> Self {
        AgentError::from(error).into()
    }
}

pub(super) fn into_js(error: MemoryError, ctx: &mut boa_engine::Context) -> boa_engine::JsError {
    SporeError::from(error).into_js(ctx)
}

#[test]
fn memory_errors_keep_their_origin_across_task_recovery() -> anyhow::Result<()> {
    for (error, class, code, source) in [
        (
            MemoryError::Denied,
            "AccessDeniedError",
            "ACCESS_DENIED",
            "access",
        ),
        (
            MemoryError::Model {
                id: "embedding".into(),
                code: "MODEL_INVALID_RESPONSE",
            },
            "ModelError",
            "MODEL_INVALID_RESPONSE",
            "model",
        ),
        (
            MemoryError::Conflict,
            "MemoryError",
            "MEMORY_VERSION_CONFLICT",
            "memory",
        ),
        (
            MemoryError::OutcomeUnknown,
            "DatabaseError",
            "DATABASE_OUTCOME_UNKNOWN",
            "database",
        ),
    ] {
        let error = AgentError::from(error);
        let restored = SporeError::from(AgentError::restore(
            &serde_json::json!(&error),
            &error.classes(),
        )?);
        assert_eq!(
            (
                restored.class,
                restored.code.as_ref(),
                restored.source.as_ref()
            ),
            (class, code, source)
        );
    }
    Ok(())
}
