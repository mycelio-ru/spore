use crate::{
    execution::ExecutionContext,
    hooks::{Hook, Observers, Queue},
    memory,
    registry::errors::AgentError,
    tools::{CallResult, Interception, Selection},
};
use serde_json::Value;
pub struct ToolCall<'a> {
    pub selection: &'a Selection,
    pub name: &'a str,
    pub args: &'a Value,
    pub task_id: &'a str,
    pub call_id: String,
    pub result_limit: Option<usize>,
}

#[allow(async_fn_in_trait)]
pub trait Host {
    fn caller(&self, subject: &str) -> Option<access::Access>;
    fn instance(&self, group: &str, id: u64) -> access::Access;
    fn memories(&self) -> Option<&memory::Registry>;
    fn chat(&self, id: &str) -> (&inference::llm::Model, &http::NamedClient);
    fn notifications(&self) -> &Queue;
    async fn allow(&self, hook: &Hook, scope: &ExecutionContext, event: &Value) -> bool;
    async fn observe(&self, observers: Observers);
    async fn resolve_tool(&self, id: &str) -> Result<(), AgentError>;
    async fn call_tool(
        &self,
        call: ToolCall<'_>,
        hooks: &mut Interception,
        on_start: impl AsyncFnOnce() -> Result<(), AgentError>,
    ) -> Result<CallResult, AgentError>;
}
