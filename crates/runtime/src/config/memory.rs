use super::ModelConfig;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::{NonZeroU32, NonZeroU64},
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Declaration {
    id: String,
    limits: Option<Limits>,
    pub(crate) extraction: Option<Extraction>,
}

#[derive(Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields)]
struct Limits {
    max_entries: Option<NonZeroU64>,
    max_entry_bytes: Option<NonZeroU64>,
    max_storage_bytes: Option<NonZeroU64>,
}

impl Declaration {
    pub(crate) fn quotas(&self) -> serde_json::Value {
        let defaults = Limits::default();
        let limits = self.limits.as_ref().unwrap_or(&defaults);
        serde_json::json!({
            "max_entries": limits.max_entries.map_or(100_000, NonZeroU64::get),
            "max_entry_bytes": limits.max_entry_bytes.map_or(65_536, NonZeroU64::get),
            "max_storage_bytes": limits.max_storage_bytes.map_or(1 << 30, NonZeroU64::get),
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Extraction {
    #[serde(default)]
    pub(crate) enabled: bool,
    pub(crate) model: Option<String>,
    triggers: Option<Vec<Trigger>>,
    conflict: Option<Conflict>,
    pub(crate) instruction: Option<String>,
    pub(crate) limits: Option<ExtractionLimits>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Trigger {
    TaskCompleted,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Conflict {
    Append,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExtractionLimits {
    pub(crate) max_tokens: Option<NonZeroU32>,
    pub(crate) timeout_ms: Option<NonZeroU32>,
    pub(crate) max_concurrent_tasks: Option<NonZeroU32>,
}

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Scope {
    User,
    Agent,
    Shared,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Access {
    Read,
    ReadWrite,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Recall {
    #[default]
    Manual,
    Auto,
    Always,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    pub id: String,
    pub scope: Scope,
    access: Access,
    #[serde(default)]
    pub recall: Recall,
    pub max_entries: Option<NonZeroU32>,
    pub max_tokens: Option<NonZeroU32>,
}

impl Binding {
    pub fn inherited(&self) -> Self {
        Self {
            access: Access::Read,
            ..self.clone()
        }
    }

    pub fn writable(&self) -> bool {
        matches!(self.access, Access::ReadWrite)
    }
}

pub(super) fn resolve(
    declarations: Vec<Declaration>,
    models: &BTreeMap<String, ModelConfig>,
    has_database: bool,
) -> Result<BTreeMap<String, Declaration>> {
    ensure!(
        has_database || declarations.is_empty(),
        "[[memory]] requires [runtime.database]"
    );
    let mut memories = BTreeMap::new();
    for item in declarations {
        let id = &item.id;
        ensure!(
            !id.trim().is_empty() && !id.contains('*'),
            "invalid memory id '{id}'"
        );
        ensure!(!memories.contains_key(id), "duplicate memory '{id}'");
        if let Some(limits) = &item.limits
            && let (Some(entry), Some(total)) = (limits.max_entry_bytes, limits.max_storage_bytes)
        {
            ensure!(
                entry <= total,
                "memory '{id}': max_entry_bytes exceeds max_storage_bytes"
            );
        }
        if let Some(extraction) = &item.extraction {
            ensure!(
                !extraction.enabled || extraction.model.is_some(),
                "memory '{id}' extraction requires a model"
            );
            if let Some(model) = &extraction.model {
                ensure!(
                    matches!(models.get(model), Some(ModelConfig::OpenAiChat(_))),
                    "memory '{id}' extraction requires an openai-chat model, got '{model}'"
                );
            }
            ensure!(
                extraction.triggers.as_ref().is_none_or(|v| v.len() == 1),
                "memory '{id}' extraction triggers must contain task_completed once"
            );
        }
        memories.insert(id.clone(), item);
    }
    Ok(memories)
}

pub(super) fn validate(
    agent: &str,
    bindings: &[Binding],
    memories: &BTreeMap<String, Declaration>,
    policy: &crate::access::Access,
) -> Result<()> {
    let mut seen = BTreeSet::new();
    for binding in bindings {
        let id = &binding.id;
        ensure!(
            memories.contains_key(id),
            "unknown memory '{id}' for agent '{agent}'"
        );
        ensure!(
            seen.insert(id),
            "duplicate memory '{id}' for agent '{agent}'"
        );
        ensure!(
            policy.permitted("memory", id, "read")
                && (!binding.writable() || policy.permitted("memory", id, "write")),
            "agent '{agent}' lacks permissions for memory '{id}'"
        );
    }
    Ok(())
}
