use crate::Result;
use crate::hooks::Hook;
use std::{collections::BTreeSet, sync::Arc};
pub struct Settings {
    pub name: Option<String>,
    pub a2a: Option<crate::registry::a2a::Connection>,
    pub approval_timeout_ms: u32,
    pub approval_tools: Arc<BTreeSet<String>>,
    pub context: crate::window::Settings,
    pub window: crate::window::Window,
    pub limits: crate::limits::Limits,
    pub concurrency: crate::Concurrency,
    pub description: Option<String>,
    pub model: String,
    pub instruction: String,
    pub tools: Option<Vec<String>>,
    pub hooks: Arc<[Hook]>,
    pub task_hooks: Arc<[Hook]>,
    pub agents: BTreeSet<String>,
    pub memory: Arc<[crate::memory::config::Binding]>,
    pub input_handler: Option<String>,
    pub recovery_volume: Option<String>,
    pub recovery_database: Option<String>,
    pub task_retention: crate::registry::TaskRetention,
    pub artifact_volume: Option<String>,
    pub persist_artifacts: bool,
    pub retention: crate::registry::artifacts::Retention,
}

impl Settings {
    pub const DEFAULT_APPROVAL_TIMEOUT_MS: u32 = 3_600_000;
    pub fn resolve_window(
        id: &str,
        context: crate::window::Settings,
        model: &inference::llm::Model,
        has_tools: bool,
    ) -> Result<crate::window::Window> {
        let window = context.resolve(model.max_context_tokens).ok_or_else(|| {
            crate::Error::ContextWindow(format!("invalid context window for agent '{id}'"))
        })?;
        if !(matches!(
            model.token_counting,
            inference::llm::TokenCounting::Auto | inference::llm::TokenCounting::Estimate
        )) {
            return Err(crate::Error::TokenCounting(format!(
                "agent '{id}' requires auto or estimate token counting"
            )));
        };
        if has_tools {
            model
                .capabilities
                .check(
                    &[inference::llm::Feature::Tools],
                    &Default::default(),
                    &Default::default(),
                )
                .map_err(|source| {
                    crate::Error::ToolSupport(
                        format!("agent '{id}' requires tool support"),
                        Box::new(source),
                    )
                })?;
        }
        Ok(window)
    }
}

#[cfg(any(test, feature = "test-utils"))]
impl Settings {
    pub fn for_test(
        id: &str,
        model: &inference::llm::Model,
        tools: Option<Vec<String>>,
    ) -> crate::Result<Self> {
        let context = crate::window::Settings::default();
        Ok(Self {
            model: "chat".into(),
            instruction: "Help".into(),
            window: Self::resolve_window(id, context, model, tools.is_some())?,
            context,
            tools,
            recovery_volume: None,
            name: None,
            a2a: None,
            approval_timeout_ms: Settings::DEFAULT_APPROVAL_TIMEOUT_MS,
            approval_tools: Default::default(),
            limits: Default::default(),
            concurrency: Default::default(),
            description: None,
            hooks: Default::default(),
            task_hooks: Default::default(),
            agents: Default::default(),
            memory: Default::default(),
            input_handler: None,
            recovery_database: None,
            task_retention: Default::default(),
            artifact_volume: None,
            persist_artifacts: false,
            retention: Default::default(),
        })
    }
}
