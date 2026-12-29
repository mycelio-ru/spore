use super::{ContextBinding, Registry};
use crate::Concurrency;
use crate::{
    registry::errors::AgentError,
    registry::store::{Record, Scope, valid_id},
};
use database::{Database, Error, Object, Timeouts, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

fn failure(code: &'static str) -> AgentError {
    AgentError::new(
        crate::registry::errors::Kind::Agent,
        code,
        "database",
        "Agent context operation failed",
    )
}

impl Registry {
    pub(in crate::registry) fn context_database(
        &self,
        owner: &str,
        who: &str,
    ) -> Option<(&Database, String)> {
        let db = self.system_database.as_deref()?;
        if !self.agents.contains_key(owner) && !self.persisted_temporary(owner) {
            return None;
        }
        Some((db, self.database_subject(who)))
    }

    pub async fn create_context(
        &self,
        owner: &str,
        who: &str,
        mode: Concurrency,
    ) -> Result<Record, AgentError> {
        let Some((db, subject)) = self.context_database(owner, who) else {
            return Ok(Record::Context(
                self.store.borrow_mut().context(owner, who, mode),
            ));
        };
        let mut params = Object::new();
        params.insert("owner", owner.to_owned());
        params.insert("subject", subject.clone());
        let id = Uuid::new_v4().to_string();
        params.insert("cid", id.clone());
        params.insert("mode", mode.as_str().to_owned());
        db.query("CREATE type::record('agent_context', $cid) SET owner = type::record('agent', $owner),
            initiator = $subject, concurrency = $mode, created_at = time::now(), last_completion_seq = 0", params)
            .await.map_err(|e| failure(match e {
                Error::OutcomeUnknown(_) => "DATABASE_OUTCOME_UNKNOWN",
                _ => "DATABASE_WRITE_FAILED",
            }))?;
        let mut store = self.store.borrow_mut();
        store
            .database_contexts
            .insert(id.clone(), ContextBinding::new(subject, true));
        Ok(Record::Context(store.insert_context(id, owner, who, mode)))
    }

    pub async fn read_contexts(
        &self,
        owner: &str,
        who: &str,
        id: Option<&str>,
    ) -> Result<Vec<Record>, AgentError> {
        let local = |store: &crate::registry::store::Store| -> Vec<Record> {
            match id {
                Some(id) => store
                    .get(owner, who, &Scope::Contexts, id)
                    .into_iter()
                    .collect(),
                None => store.find(owner, who, &Scope::Contexts),
            }
        };
        let Some((db, subject)) = self.context_database(owner, who) else {
            return Ok(local(&self.store.borrow()));
        };
        let mut params = Object::new();
        params.insert("owner", owner.to_owned());
        params.insert("subject", subject.clone());
        let sql = if let Some(id) = id {
            params.insert("cid", id.to_owned());
            "SELECT record::id(id) AS cid, concurrency FROM type::record('agent_context', $cid)
             WHERE owner = type::record('agent', $owner) AND initiator = $subject"
        } else {
            "SELECT record::id(id) AS cid, concurrency, created_at FROM agent_context
             WHERE owner = type::record('agent', $owner) AND initiator = $subject ORDER BY created_at, cid"
        };
        let result = db
            .read(Timeouts::default().request, |db| {
                db.query(sql, params.clone())
            })
            .await
            .map_err(|e| {
                failure(match e {
                    Error::ReadDeadline => "DATABASE_TIMEOUT",
                    Error::ReadUnavailable { .. } => "DATABASE_UNAVAILABLE",
                    _ => "DATABASE_READ_FAILED",
                })
            })?;
        let invalid = || failure("DATABASE_READ_FAILED");
        let [Value::Array(rows)] = result.as_slice() else {
            return Err(invalid());
        };
        let mut store = self.store.borrow_mut();
        let mut selected = Vec::with_capacity(rows.len());
        for row in rows {
            let Value::Object(row) = row else {
                return Err(invalid());
            };
            let (Some(Value::String(cid)), Some(Value::String(mode))) =
                (row.get("cid"), row.get("concurrency"))
            else {
                return Err(invalid());
            };
            if !valid_id(cid) || id.is_some_and(|id| id != cid) {
                return Err(invalid());
            }
            let mode: Concurrency =
                serde_json::from_value(mode.clone().into()).map_err(|_| invalid())?;
            if let Some(record) = store.records.get(cid) {
                let Record::Context(c) = record else {
                    return Err(invalid());
                };
                if c.owner_id != owner
                    || c.concurrency != mode
                    || store
                        .database_contexts
                        .get(cid)
                        .is_some_and(|binding| binding.subject != subject)
                    || (c.initiator != who && !store.database_contexts.contains_key(cid))
                {
                    return Err(invalid());
                }
            }
            selected.push((cid, mode));
        }
        let mut records = Vec::with_capacity(selected.len());
        let mut current = BTreeSet::new();
        for (cid, mode) in selected {
            // A singleton group may restart with another instance ID.
            let record = store
                .get(owner, who, &Scope::Contexts, cid)
                .unwrap_or_else(|| {
                    Record::Context(store.insert_context(cid.clone(), owner, who, mode))
                });
            let binding = store
                .database_contexts
                .entry(cid.clone())
                .or_insert_with(|| ContextBinding::new(subject.clone(), false));
            if binding.created_here {
                current.insert(cid);
            } else {
                records.push(record);
            }
        }
        // shortcut: preserve registration order with local contexts while A2A and legacy recovery can still supply local contexts.
        records.extend(local(&store).into_iter().filter(|record| {
            let Record::Context(c) = record else {
                return false;
            };
            !store.database_contexts.contains_key(&c.id) || current.contains(&c.id)
        }));
        Ok(records)
    }
}
