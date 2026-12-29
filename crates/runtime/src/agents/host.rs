use crate::{
    Runtime,
    bindings::Resources,
    execution::ExecutionContext,
    executor::hooks::{Hook, Observers, Queue},
    memory,
    models::LoadedModel,
    tools::{CallResult, Interception},
};
use serde_json::Value;
use tokio::sync::watch;

use super::{Host, ToolCall, errors::AgentError};
struct JsHost<'a> {
    runtime: &'a Runtime,
    resources: &'a Resources,
    stop: &'a watch::Receiver<bool>,
}

impl Host for JsHost<'_> {
    fn caller(&self, subject: &str) -> Option<crate::access::Access> {
        super::caller(&self.runtime.config, &[], subject)
    }
    fn instance(&self, group: &str, id: u64) -> crate::access::Access {
        self.runtime.config.access.instance(group, id)
    }
    fn memories(&self) -> Option<&memory::Registry> {
        self.resources.shared.memories.as_deref()
    }

    fn chat(&self, id: &str) -> (&inference::llm::Model, &http::NamedClient) {
        let LoadedModel::Chat { model, client } = self.resources.shared.models[id].as_ref() else {
            unreachable!("agent model validated at startup")
        };
        (model, client)
    }

    fn notifications(&self) -> &Queue {
        &self.runtime.call_notifications
    }

    async fn allow(&self, hook: &Hook, scope: &ExecutionContext, event: &Value) -> bool {
        let mut local = self.resources.clone();
        local.execution = scope.clone();
        self.runtime
            .hook(hook, local, self.stop.clone(), Some(event))
            .await
            .is_ok()
    }

    async fn observe(&self, observers: Observers) {
        self.runtime
            .dispatch_observers(observers, self.resources, self.stop)
            .await;
    }

    async fn resolve_tool(&self, id: &str) -> Result<(), AgentError> {
        self.runtime.config.tools[id]
            .definition(id, self.resources)
            .await?;
        Ok(())
    }

    async fn call_tool(
        &self,
        call: ToolCall<'_>,
        hooks: &mut Interception,
        on_start: impl AsyncFnOnce() -> Result<(), AgentError>,
    ) -> Result<CallResult, AgentError> {
        let mut tools = self
            .runtime
            .tool_calls(call.selection.clone(), self.resources, self.stop);
        tools.result_limit = call.result_limit;
        tools
            .call_with_id(
                call.name,
                call.args,
                Some(call.task_id),
                call.call_id,
                hooks,
                async || on_start().await.map_err(Into::into),
            )
            .await
            .map_err(Into::into)
    }
}

impl Runtime {
    pub(crate) async fn start_agents(
        &self,
        resources: &Resources,
        stop: &watch::Receiver<bool>,
    ) -> crate::Result<()> {
        let host = JsHost {
            runtime: self,
            resources,
            stop,
        };
        Ok(resources.agents.start_configured(&host, stop).await?)
    }

    pub(crate) async fn run_agents(&self, resources: &Resources, stop: watch::Receiver<bool>) {
        let host = JsHost {
            runtime: self,
            resources,
            stop: &stop,
        };
        resources.agents.run(&host, &stop).await;
    }
}
