//! Only a failed turn can be finalized here. Never restart its model, tools or hooks.
use super::{
    AgentError, Database, Object, Rc, RegisteredTask, Registry, Row, Status, TaskRevision,
    ancestors,
};
use crate::registry::persistence::queries;
use uuid::Uuid;

pub(in crate::registry) struct UnconfirmedCall {
    pub(super) id: Uuid,
    pub(super) next: TaskRevision,
    pub(super) call: serde_json::Value,
    pub(super) uncertain: bool,
}

pub(in crate::registry) struct FailedWrite {
    task: Rc<RegisteredTask>,
    id: Uuid,
    next: TaskRevision,
    row: Row,
    call: Option<UnconfirmedCall>,
}

#[derive(serde::Deserialize)]
struct Head {
    revision: u64,
    status: Status,
    last_seq: usize,
    last_write: String,
    call_id: Option<String>,
    call_state: Option<String>,
}

impl Registry {
    pub(super) async fn write_failure(
        &self,
        db: &Database,
        task: &Rc<RegisteredTask>,
        mut row: Row,
        next: TaskRevision,
    ) -> Result<(), AgentError> {
        let call = task.unconfirmed_call.take();
        if let Some(attempt) = &call
            && attempt.call.get("remaining").is_some()
        {
            // If the result transaction rolled back, close the known result with the failure.
            row.0.insert("call", attempt.call.clone());
        }
        if let Some(previous) = task.database_write.get() {
            row.0.insert("required_write", previous.to_string());
        }
        let id = Uuid::new_v4();
        if !call.as_ref().is_some_and(|c| c.uncertain) {
            match Self::write_transitions(db, vec![row.clone()], id).await {
                Ok(()) => {
                    next.publish(task, id);
                    return Ok(());
                }
                Err(error) if error.code == "DATABASE_OUTCOME_UNKNOWN" => {}
                Err(error) => return Err(error),
            }
        }
        // Keep the redacted event rows before publish_finish releases the working prompt.
        self.store.borrow_mut().failed_writes.push(FailedWrite {
            task: task.clone(),
            id,
            next,
            row,
            call,
        });
        Ok(())
    }

    pub(in crate::registry) async fn reconcile_failures(&self, db: &Database) {
        let pending = std::mem::take(&mut self.store.borrow_mut().failed_writes);
        let mut pending = pending.into_iter();
        while let Some(mut write) = pending.next() {
            match self.reconcile_failure(db, &mut write).await {
                Ok(true) => write.next.publish(&write.task, write.id),
                Err(e)
                    if matches!(
                        e.code.as_ref(),
                        "DATABASE_TIMEOUT" | "DATABASE_UNAVAILABLE" | "DATABASE_OUTCOME_UNKNOWN"
                    ) =>
                {
                    // Do not multiply one database outage by the number of failed turns.
                    let mut store = self.store.borrow_mut();
                    store.failed_writes.push(write);
                    store.failed_writes.extend(pending);
                    break;
                }
                _ => tracing::warn!(
                    task_id = write.task.task.id,
                    "Cannot reconcile failed turn with stored revision"
                ),
            }
        }
    }

    async fn reconcile_failure(
        &self,
        db: &Database,
        write: &mut FailedWrite,
    ) -> Result<bool, AgentError> {
        let task = &write.task;
        let mut params = Object::new();
        params.insert("tid", task.task.id.clone());
        params.insert("owner", task.task.owner_id.clone());
        params.insert("subject", self.task_subject(task));
        params.insert("cid", task.task.context_id.clone());
        params.insert("executor", task.executor_id().to_owned());
        let rows: Vec<Head> = queries::select(db, "
            LET $state = type::record('agent_execution', $tid);
            LET $call = IF $state.continuation.call_id != NONE {
                type::record('agent_call', $state.continuation.call_id)
            };
            SELECT revision, status, last_seq, last_write,
                $state.continuation.call_id AS call_id,
                IF $call.task = id { $call.state } AS call_state
            FROM type::record('agent_task', $tid)
            WHERE owner = type::record('agent', $owner) AND initiator = $subject
                AND executor = type::record('agent', $executor) AND context = type::record('agent_context', $cid)
                AND ((status = 'failed' AND finished_at != NONE AND $state.id = NONE)
                    OR (status = 'working' AND finished_at = NONE AND $state.task = id
                        AND $state.revision = revision AND $state.phase = status))", params).await?;
        let [head] = rows.as_slice() else {
            return Ok(false);
        };
        let matches = |r: TaskRevision| r.matches(head.revision, head.status, head.last_seq);
        if matches(write.next) {
            return Ok(head.last_write == write.id.to_string());
        }
        let chain = self.store.borrow().lineage(task);
        let _usage = chain[0]
            .usage_write
            .get_or_init(Default::default)
            .lock()
            .await;
        if matches(TaskRevision::current(task)?) {
            if task
                .database_write
                .get()
                .is_none_or(|id| id.to_string() != head.last_write)
            {
                return Ok(false);
            }
        } else {
            // Only our own immediately preceding call can advance the event prefix.
            let Some(call) = &write.call else {
                return Ok(false);
            };
            let sent = call.call.get("remaining").is_some();
            let expected = if !sent {
                "dispatched"
            } else if call.call["failure"].is_null() {
                "completed"
            } else {
                "failed"
            };
            if !matches(call.next)
                || head.last_write != call.id.to_string()
                || head.call_id.as_deref() != call.call["id"].as_str()
                || head.call_state.as_deref() != Some(expected)
            {
                return Ok(false);
            }
            call.next.publish(task, call.id);
            (write.row, write.next) =
                self.transition_row(&chain, Status::Failed, &[], task.outcome())?;
            if !sent {
                write.row.0.insert("not_sent", call.call["id"].clone());
            }
        }
        write
            .row
            .0
            .insert("required_write", head.last_write.clone());
        write
            .row
            .0
            .insert("ancestors", ancestors(&chain, std::time::Instant::now()));
        Self::write_transitions(db, vec![write.row.clone()], write.id).await?;
        Ok(true)
    }
}
