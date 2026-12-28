use std::{borrow::Cow, fmt};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct SporeError {
    #[serde(skip)]
    pub class: &'static str,
    pub code: Cow<'static, str>,
    pub source: Cow<'static, str>,
    pub message: String,
    pub retryable: bool,
    pub details: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<Box<Self>>,
}

impl SporeError {
    pub fn new(
        class: &'static str,
        code: impl Into<Cow<'static, str>>,
        source: &'static str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            class,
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
            .map(|e| e.class.to_owned())
            .collect()
    }

    pub fn restore(data: &serde_json::Value, classes: &[String]) -> anyhow::Result<Self> {
        // A journal entry must never select an arbitrary JS global as its error prototype.
        const CLASSES: &[&str] = &[
            "SporeError",
            "AgentError",
            "ToolError",
            "ModelError",
            "TimeoutError",
            "AccessDeniedError",
            "ChannelClosedError",
        ];
        let mut error: Self = serde_json::from_value(data.clone())?;
        let mut current = Some(&mut error);
        for name in classes {
            let Some(item) = current else {
                anyhow::bail!("unexpected error class");
            };
            let Some(&class) = CLASSES.iter().find(|&&c| c == name) else {
                anyhow::bail!("invalid error class");
            };
            anyhow::ensure!(
                !item.code.is_empty() && !item.source.is_empty(),
                "invalid task error"
            );
            item.class = class;
            current = item.cause.as_deref_mut();
        }
        anyhow::ensure!(current.is_none(), "missing error class");
        Ok(error)
    }
}

impl fmt::Display for SporeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} [{}]: {}", self.class, self.code, self.message)
    }
}

impl std::error::Error for SporeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause.as_deref().map(|cause| cause as _)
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
    let mut classes = error.classes();
    let restored = SporeError::restore(&data, &classes)?;
    assert_eq!(restored.classes(), classes);
    assert_eq!(serde_json::json!(restored), data);
    assert!(SporeError::restore(&data, &classes[..1]).is_err());
    classes[1] = "Object".into();
    assert!(SporeError::restore(&data, &classes).is_err());
    Ok(())
}
