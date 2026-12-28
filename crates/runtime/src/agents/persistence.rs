//! Durable agent definitions in the private project database.
mod artifacts;
pub(super) use artifacts::VersionFilter;
mod contexts;
pub(super) mod extraction;
pub(super) mod incoming;
pub(super) mod queries;
mod restore;
pub(super) use restore::RecoveryQueue;
mod retention;
mod tasks;
mod transition;
pub(super) use transition::{CallWrite, FailedWrite, UnconfirmedCall};
mod writes;

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(super) struct TaskRevision {
    revision: u64,
    // Public positions are stable across live subscriptions and recovery journals.
    seq: usize,
    #[serde(default)]
    internal: usize,
    status: agent::Status,
}

impl TaskRevision {
    pub(super) fn matches(self, revision: u64, status: agent::Status, seq: usize) -> bool {
        self.revision == revision && self.status == status && self.last_seq() == seq
    }

    fn last_seq(self) -> usize {
        self.seq + self.internal
    }
}

pub(super) struct ContextBinding {
    pub(super) subject: String,
    created_here: bool,
    completion: std::rc::Rc<tokio::sync::Mutex<()>>,
}

impl ContextBinding {
    fn new(subject: String, created_here: bool) -> Self {
        Self {
            subject,
            created_here,
            completion: Default::default(),
        }
    }
}

use super::{Agent, Registry, TaskRetention};
use crate::{config::AgentConfig, executor::hooks::Hook, tools::Selection};
use database::Object;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn hooks(list: &[Hook]) -> Vec<Value> {
    list.iter()
        .map(|hook| {
            let (point, module, handler) = hook.key();
            json!({"point":point.name(), "module":module, "handler":handler,
            "background":hook.background, "binding":hook.recovery_id()})
        })
        .collect()
}

pub(super) fn definition_hash(spec: &Value) -> String {
    format!("{:x}", Sha256::digest(spec.to_string()))
}

// Preserve existing recovery signatures when the provider chooses the default.
pub(super) fn model_identity(model: &llm::Model) -> Value {
    match model.enable_thinking {
        None => json!(model.name),
        Some(enabled) => json!({"name":model.name, "enable_thinking":enabled}),
    }
}

impl Registry {
    pub(super) fn definition(
        &self,
        id: &str,
        agent: &Agent,
        config: Option<&AgentConfig>,
        tasks: TaskRetention,
    ) -> Value {
        let Selection::Agent {
            ids,
            hooks: bindings,
            approval_tools,
            ..
        } = &agent.tools
        else {
            unreachable!("validated agent tools")
        };
        // Whitelist behavior, never serialize credentials, HTTP headers or access grants.
        let remote = self.remotes.get(id).map(|r| {
            let mut card = r.card.clone();
            card.set_query(None);
            json!({"card_hash":format!("{:x}", Sha256::digest(card.as_str())), "http_client":r.client_id})
        });
        let model = self.models.get(&agent.model).map(|m| {
            let mut settings = json!({
                "name": m.name, "stream": m.stream, "http_client": m.http_client,
                "endpoint_hash": format!("{:x}", Sha256::digest(m.endpoint.as_str())),
            });
            if let Some(enabled) = m.enable_thinking {
                settings["enable_thinking"] = enabled.into();
            }
            settings
        });
        let limits = agent.limits;
        let retention = agent.artifacts.policy;
        let mut settings = json!({
            "name": config.and_then(|c| c.name.as_ref()),
            "description": agent.description,
            "model": model,
            "remote": remote,
            "targets": agent.targets,
            "input_handler": agent.input_handler,
            "window": agent.window,
            "concurrency": agent.concurrency,
            "limits": limits,
            "max_concurrent_tasks": limits.max_concurrent_tasks,
            "max_queue_size": limits.max_queue_size,
            "max_storage_bytes": limits.max_storage_bytes,
            "approval_tools": approval_tools.as_ref(),
            "approval_timeout_ms": agent.approval_timeout_ms,
            "hooks": hooks(bindings),
            "task_hooks": hooks(&agent.task_hooks),
            "tasks": {"max_count":tasks.max_count, "ttl_ms":tasks.ttl_ms},
            "artifacts": {"volume":config.and_then(|c| c.artifact_volume.as_ref()), "persist":config.is_some_and(|c| c.persist_artifacts),
                "max_versions":retention.max_versions, "max_count":retention.max_count, "ttl_ms":retention.ttl_ms},
        });
        // Preserve the existing version hash for projects without memory bindings.
        if !agent.memory.is_empty() {
            settings["memory"] = json!(agent.memory.as_ref());
        }
        json!({
            "id": id, "kind": if config.is_none() { "temporary" } else if agent.remote { "remote" } else { "configured" },
            "model": agent.model, "instruction": agent.instruction, "tools": ids.as_ref(), "settings": settings
        })
    }

    pub(super) async fn register_definitions(
        db: &database::Database,
        mut definitions: Vec<Value>,
    ) -> Result<(), database::Error> {
        for spec in &mut definitions {
            spec["config_hash"] = definition_hash(spec).into();
        }
        let mut params = Object::new();
        params.insert("agents", Value::Array(definitions));
        db.query(include_str!("persistence/register.surql"), params)
            .await?;
        Ok(())
    }

    pub(super) fn database_subject(&self, who: &str) -> String {
        let store = self.store.borrow();
        store
            .stable_subject(who)
            .map(str::to_owned)
            .unwrap_or_else(|| {
                // Instance numbers can be reused by a different runtime.
                format!("run:{}:{who}", store.run_id.get_or_init(uuid::Uuid::new_v4))
            })
    }

    pub(crate) async fn register_configured(
        &self,
        config: &crate::config::Config,
    ) -> anyhow::Result<()> {
        let Some(db) = &self.system_database else {
            return Ok(());
        };
        if self.agents.is_empty() {
            return Ok(());
        }
        let definitions = self
            .agents
            .iter()
            .map(|(id, agent)| {
                self.definition(
                    id,
                    agent,
                    Some(&config.agents[id]),
                    config.agents[id].task_retention,
                )
            })
            .collect();
        Self::register_definitions(db, definitions)
            .await
            .map_err(|error| match error {
                database::Error::OutcomeUnknown(_) => {
                    anyhow::anyhow!("runtime.database: agent registration not confirmed")
                }
                _ => anyhow::anyhow!("runtime.database: agent registration failed"),
            })?;
        Ok(())
    }
}
