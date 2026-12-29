use crate::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::{NonZeroU32, NonZeroU64},
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    id: String,
    limits: Option<Limits>,
    pub extraction: Option<Extraction>,
}

#[derive(Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields)]
struct Limits {
    max_entries: Option<NonZeroU64>,
    max_entry_bytes: Option<NonZeroU64>,
    max_storage_bytes: Option<NonZeroU64>,
}

impl Declaration {
    pub fn quotas(&self) -> serde_json::Value {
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
pub struct Extraction {
    #[serde(default)]
    pub enabled: bool,
    pub model: Option<String>,
    triggers: Option<Vec<Trigger>>,
    conflict: Option<Conflict>,
    pub instruction: Option<String>,
    pub limits: Option<ExtractionLimits>,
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
pub struct ExtractionLimits {
    pub max_tokens: Option<NonZeroU32>,
    pub timeout_ms: Option<NonZeroU32>,
    pub max_concurrent_tasks: Option<NonZeroU32>,
}

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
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
pub enum Recall {
    #[default]
    Manual,
    Auto,
    Always,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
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

pub fn resolve(
    declarations: Vec<Declaration>,
    is_chat_model: impl Fn(&str) -> bool,
    has_database: bool,
) -> Result<BTreeMap<String, Declaration>> {
    if !(has_database || declarations.is_empty()) {
        return Err(crate::Error::MemoryDatabase);
    }
    let mut memories = BTreeMap::new();
    for item in declarations {
        let id = &item.id;
        if !(!id.trim().is_empty() && !id.contains('*')) {
            return Err(crate::Error::MemoryId(format!("invalid memory id '{id}'")));
        }
        if memories.contains_key(id) {
            return Err(crate::Error::DuplicateMemory(format!(
                "duplicate memory '{id}'"
            )));
        }
        if let Some(limits) = &item.limits
            && let (Some(entry), Some(total)) = (limits.max_entry_bytes, limits.max_storage_bytes)
        {
            if entry > total {
                return Err(crate::Error::MemoryLimit(format!(
                    "memory '{id}': max_entry_size exceeds max_storage_size"
                )));
            }
        }
        if let Some(extraction) = &item.extraction {
            if !(!extraction.enabled || extraction.model.is_some()) {
                return Err(crate::Error::ExtractionModel(format!(
                    "memory '{id}' extraction requires a model"
                )));
            }
            if let Some(model) = &extraction.model {
                if !is_chat_model(model) {
                    return Err(crate::Error::ExtractionChat(format!(
                        "memory '{id}' extraction requires an openai-chat model, got '{model}'"
                    )));
                }
            }
            if !(extraction.triggers.as_ref().is_none_or(|v| v.len() == 1)) {
                return Err(crate::Error::ExtractionTrigger(format!(
                    "memory '{id}' extraction triggers must contain task_completed once"
                )));
            }
        }
        memories.insert(id.clone(), item);
    }
    Ok(memories)
}

pub fn validate(
    agent: &str,
    bindings: &[Binding],
    memories: &BTreeMap<String, Declaration>,
    policy: &::access::Access,
) -> Result<()> {
    let mut seen = BTreeSet::new();
    for binding in bindings {
        let id = &binding.id;
        if !memories.contains_key(id) {
            return Err(crate::Error::MemoryUnknown(format!(
                "unknown memory '{id}' for agent '{agent}'"
            )));
        }
        if !seen.insert(id) {
            return Err(crate::Error::MemoryDuplicate(format!(
                "duplicate memory '{id}' for agent '{agent}'"
            )));
        }
        if !(policy.permitted("memory", id, "read")
            && (!binding.writable() || policy.permitted("memory", id, "write")))
        {
            return Err(crate::Error::MemoryAccess(format!(
                "agent '{agent}' lacks permissions for memory '{id}'"
            )));
        };
    }
    Ok(())
}
