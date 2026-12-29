use super::queries;
use crate::registry::errors::ExtractionError;
use crate::{memory::config::Scope, registry::errors::AgentError, registry::recall::TaskBindings};
use database::{Database, Object};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Serialize, Deserialize, PartialEq, Clone)]
pub(in crate::registry) struct Plan {
    pub resource: String,
    pub model: String,
    pub signature: String,
    pub max_tokens: u32,
    pub timeout_ms: u32,
    pub max_concurrent_tasks: u32,
}

#[derive(Deserialize)]
pub(in crate::registry) struct Job {
    pub tid: String,
    pub owner: String,
    pub executor: String,
    pub initiator: String,
    pub direct: bool,
    pub plans: Vec<Plan>,
    pub bindings: TaskBindings,
    last: i64,
}

impl Job {
    pub async fn read(db: &Database, tid: &str) -> Result<Option<Self>, AgentError> {
        let mut p = Object::new();
        p.insert("tid", tid.to_owned());
        let sql = "SELECT record::id(id) AS tid, record::id(owner) AS owner,
            initiator, request.direct_submission = true AS direct, record::id(executor) AS executor,
            {revision:revision, bindings:owner_version.settings.memory ?? [], target:record::id(executor),
             delegated:executor_version.settings.memory ?? []} AS bindings,
            request.extractions AS plans, last_seq - 2 AS last
            FROM type::record('agent_task',$tid)
            WHERE status='completed' AND request.extractions != NONE
                AND context.owner=owner AND context.initiator=initiator
                AND owner_version.agent=owner AND executor_version.agent=executor
                AND result_event.task=id AND result_event.seq=last_seq AND result_event.kind='final'";
        let mut rows = queries::select(db, sql, p).await?;
        Ok(rows.pop())
    }

    fn params(&self) -> Object {
        let mut p = Object::new();
        p.insert("tid", self.tid.clone());
        p.insert("revision", self.bindings.revision as i64);
        p.insert("last", self.last);
        p.insert("owner", self.owner.clone());
        p.insert("executor", self.executor.clone());
        p.insert("initiator", self.initiator.clone());
        p
    }

    pub async fn messages(
        &self,
        db: &Database,
        resource: &str,
    ) -> Result<Vec<Value>, ExtractionError> {
        let mut params = self.params();
        params.insert("resource", resource.to_owned());
        let sql = "
            LET $job=type::record('agent_task',$tid);
            LET $sensitive=SELECT id FROM agent_event WHERE task=$job AND data.sensitive=true LIMIT 1;
            SELECT seq, record::id(id) AS eid, data.message AS msg FROM agent_event
                WHERE task=$job AND context=$job.context AND visibility='public' AND kind='message'
                AND seq >= 2 AND seq <= $last AND $job.revision=$revision
                AND type::record('memory',$resource).state='active'
                AND $resource IN ($job.request.extractions ?? []).map(|$p| $p.resource)
                AND $resource NOT IN ($job.request.forgotten_memory ?? [])
                AND $job.request.metadata.sensitive != true AND array::len($sensitive)=0
                ORDER BY seq";
        let rows: Vec<Value> = queries::select(db, sql, params)
            .await
            .map_err(|_| ExtractionError::Read)?;
        if rows.first().is_none_or(|r| r["seq"] != 2)
            || rows.last().is_none_or(|r| r["seq"] != self.last)
        {
            return Err(ExtractionError::Skipped);
        }
        let mut messages = vec![];
        for row in rows {
            let msg = &row["msg"];
            if row["eid"].as_str().is_none()
                || msg["sensitive"] == true
                || !matches!(msg["role"].as_str(), Some("user" | "assistant"))
                || msg["id"].as_str().and_then(|id| id.strip_prefix('m')) != row["eid"].as_str()
            {
                return Err(ExtractionError::Skipped);
            }
            let content = match &msg["content"] {
                Value::String(text) => text.clone(),
                Value::Array(parts) => parts
                    .iter()
                    .filter(|p| p["type"] == "text")
                    .filter_map(|p| p["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => continue,
            };
            if !content.trim().is_empty() {
                messages.push(json!({"role":msg["role"],"id":msg["id"],"content":content}));
            }
        }
        if !messages.iter().any(|m| m["role"] == "user") {
            return Err(ExtractionError::Skipped);
        }
        Ok(messages)
    }

    pub async fn publish(
        &self,
        db: &Database,
        plan: &Plan,
        result: Result<Vec<Value>, ExtractionError>,
        usage: crate::limits::Tokens,
        allowed: impl Fn() -> bool,
    ) -> bool {
        let Some(binding) = self
            .bindings
            .bindings
            .iter()
            .find(|b| b.id == plan.resource)
        else {
            return false;
        };
        let (kind, subject) = match binding.scope {
            Scope::Shared => ("shared", ""),
            Scope::Agent => ("agent", self.owner.as_str()),
            Scope::User => (
                "user",
                self.initiator
                    .strip_prefix("principal:")
                    .unwrap_or_default(),
            ),
        };
        let mut params = self.params();
        params.insert("resource", plan.resource.clone());
        params.insert("kind", kind.to_owned());
        params.insert("subject", subject.to_owned());
        params.insert("plan", json!(plan));
        params.insert("usage", json!(usage));
        let mut result = result;
        // A lost acknowledgement must not cause another model call or a second set of entries.
        for attempt in 0..3 {
            if attempt != 0 {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            if !allowed() {
                result = Err(ExtractionError::Denied);
            }
            let mut p = params.clone();
            match &result {
                Ok(rows) => {
                    p.insert("items", json!(rows));
                }
                Err(code) => {
                    p.insert("failure", code.to_string());
                }
            }
            if db
                .query(
                    include_str!("../../../asset/persistence/extraction.surql"),
                    p,
                )
                .await
                .is_ok()
            {
                return true;
            }
        }
        false
    }
}
