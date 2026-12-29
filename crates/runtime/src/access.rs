pub(crate) use ::access::{Access, AgentAuthority};

pub(crate) fn denied() -> crate::errors::SporeError {
    crate::errors::SporeError::new(
        "AccessDeniedError",
        "ACCESS_DENIED",
        "access",
        "Access denied",
    )
}
