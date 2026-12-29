use super::TaskRevision;
use crate::{registry::errors::AgentError, registry::events::RegisteredTask};
use database::{Database, Error, Object, Timeouts, Value};
use serde_json::json;

pub(super) fn expected(
    task: &RegisteredTask,
    subject: &str,
    executor: Option<&str>,
    next: TaskRevision,
) -> serde_json::Value {
    json!({
        "tid":task.task.id, "owner":task.task.owner_id, "subject":subject,
        "cid":task.task.context_id, "executor":executor, "revision":next.revision,
        "status":next.status.as_str(), "seq":next.last_seq()
    })
}

// A competing writer can reach the same status, revision and event number.
const CONFIRM: &str = "RETURN $expected.all(|$op| {
    LET $job = type::record('agent_task', $op.tid);
    LET $executor = IF $op.executor != NULL { type::record('agent', $op.executor) };
    LET $state = type::record('agent_execution', $op.tid);
    LET $matches = IF $job.finished_at != NONE { $state.id = NONE } ELSE {
        $state.task = $job AND $state.revision = $op.revision AND $state.phase = $op.status
    };
    RETURN $matches AND $job.last_write = $write_id AND $job.revision = $op.revision
        AND $job.status = $op.status AND $job.last_seq = $op.seq
        AND $job.owner = type::record('agent', $op.owner) AND $job.initiator = $op.subject
        AND $job.context = type::record('agent_context', $op.cid) AND $job.executor = $executor;
})";

pub(super) async fn commit(
    db: &Database,
    sql: &str,
    params: Object,
    expected: Vec<serde_json::Value>,
) -> Result<(), AgentError> {
    commit_with_id(db, sql, params, expected, uuid::Uuid::new_v4()).await
}

pub(super) async fn commit_with_id(
    db: &Database,
    sql: &str,
    mut params: Object,
    expected: Vec<serde_json::Value>,
    id: uuid::Uuid,
) -> Result<(), AgentError> {
    let id = id.to_string();
    params.insert("write_id", id.clone());
    let mut check = Object::new();
    check.insert("write_id", id);
    check.insert("expected", serde_json::Value::Array(expected));
    commit_checked(db, sql, params, CONFIRM, check).await
}

pub(super) async fn commit_checked(
    db: &Database,
    sql: &str,
    params: Object,
    confirm: &str,
    check: Object,
) -> Result<(), AgentError> {
    let Err(error) = db.query(sql, params).await else {
        return Ok(());
    };

    // Retry only the projection, never the transaction or the model call.
    let result = db
        .read(Timeouts::default().request, |db| {
            db.query(confirm, check.clone())
        })
        .await;
    if matches!(result.as_deref(), Ok([Value::Bool(true)])) {
        return Ok(());
    }
    let code = match error {
        Error::OutcomeUnknown(_) | Error::Conversion { .. } => "DATABASE_OUTCOME_UNKNOWN",
        _ => "DATABASE_WRITE_FAILED",
    };
    Err(AgentError::new(
        crate::registry::errors::Kind::Agent,
        code,
        "database",
        "Task write failed",
    ))
}
