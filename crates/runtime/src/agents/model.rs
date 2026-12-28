use super::{Agent, hooks::Operation, limits::Step};
use crate::{Runtime, bindings::Resources, error::SporeError, models::LoadedModel};
use agent::Action;
use serde_json::json;
use tokio::sync::watch;

impl Agent {
    pub(super) fn model_error(&self, code: &'static str) -> SporeError {
        let mut error = SporeError::new(
            "ModelError",
            code,
            "model",
            format!("model '{}': {code}", self.model),
        );
        error.details = json!({"modelId":self.model});
        error
    }
}

impl Runtime {
    pub(super) async fn generate_action(
        &self,
        resources: &Resources,
        stop: &watch::Receiver<bool>,
        agent: &Agent,
        step: &mut Step,
        request_id: &str,
    ) -> Result<Action, SporeError> {
        let LoadedModel::Chat { model, client } = resources.shared.models[&agent.model].as_ref()
        else {
            unreachable!("agent model validated at startup")
        };
        let store = &resources.agents.store;
        let format = (step.active()?.is_input_job.get()
            && model.capabilities.0.get(&llm::Feature::StructuredOutput) != Some(&false))
        .then(|| json!({"type":"json_object"}));
        step.load_memory(resources, agent).await?;
        let (messages, options) = step.prompt(&resources.agents, format)?;
        let task = step.active()?;
        let mut after = self
            .before_agent_call(
                resources,
                stop,
                agent,
                task,
                request_id,
                Operation::Model {
                    stream: model.stream,
                    messages: messages.len(),
                    options: &options,
                },
            )
            .await?;
        resources.agents.check_run(task, agent)?;
        if let crate::tools::Selection::Agent { executor, .. } = &agent.tools
            && !executor.enforce("model", &agent.model, "run")
        {
            return Err(crate::access::denied());
        }
        if !step.knowledge.allowed() {
            return Err(crate::access::denied());
        }
        step.start_generation(&store.borrow(), &agent.model, request_id)
            .inspect_err(|error| {
                if let Some(observers) = &mut after {
                    observers.outcome(Err(&error.code));
                }
            })?;
        if let Err(error) = task.save_generation() {
            store.borrow().interrupt_generation(task);
            return Err(error);
        }
        if let Some(observers) = &mut after {
            observers.started = true;
        }
        let reply = model
            .generate_checked(
                client,
                messages,
                options,
                model.stream,
                async |text| {
                    if model.stream {
                        task.delta(request_id, text).await;
                    }
                    Ok(())
                },
                || step.knowledge.allowed(),
            )
            .await
            .map_err(|error| {
                agent.model_error(match error {
                    llm::ChatError::Input(_) => "MODEL_INVALID_REQUEST",
                    llm::ChatError::Failure("ACCESS_DENIED") => return crate::access::denied(),
                    llm::ChatError::Failure(code) => code,
                })
            });
        let usage = step.usage(
            &store.borrow(),
            reply
                .as_ref()
                .map_or(&serde_json::Value::Null, |v| &v["usage"]),
        );
        let mut summary = serde_json::Value::Null;
        let action = reply.and_then(|value| {
            if after.is_some() {
                summary = json!({
                    "finishReason":value["finishReason"], "usage":value["usage"],
                    "toolCallCount":value["message"]["toolCalls"].as_array().map_or(0, Vec::len)
                });
            }
            Action::from_reply(value).ok_or_else(|| agent.model_error("MODEL_INVALID_RESPONSE"))
        });
        if let Some(observers) = &mut after {
            observers.outcome(match &action {
                Ok(_) => Ok((&summary, "success")),
                Err(error) => Err(&error.code),
            });
        }
        usage?;
        if task.database_registration.get()
            && let Ok(Action::Tools { content, calls }) = &action
        {
            // A whole batch is known before the first approval, including later sensitive calls.
            let sensitive = calls.iter().any(|c| {
                crate::tools::Annotations::for_tool(&resources.agents.tools, &c.name).sensitive
            });
            let message = if sensitive {
                let ids: Vec<_> = calls
                    .iter()
                    .map(|c| json!({"id":c.id,"name":c.name}))
                    .collect();
                json!({"role":"assistant","toolCalls":ids,"sensitive":true})
            } else {
                json!({"role":"assistant","content":content,"toolCalls":calls})
            };
            task.prompt.borrow_mut().internal.insert(
                task.len(),
                json!({"requestId":request_id,"message":message}).into(),
            );
        }
        if let Some(observers) = after {
            self.dispatch_observers(observers, resources, stop).await;
            step.active()?;
        }
        action
    }
}
