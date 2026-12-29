use super::Registry;
use crate::{
    access::Access,
    registry::errors::AgentError,
    registry::{
        events::{Approval, ApprovalInfo, RegisteredTask, Subscription},
        requests::{Command, Info, Reply},
        store::{Scope, valid_id},
    },
};
use database::{Database, Error, Object, Timeouts, Value as Db, surrealdb::types::Number};
use serde::Deserialize;
use serde_json::Value;
use std::{rc::Rc, sync::Arc};

fn failure(error: Error) -> AgentError {
    let code = match error {
        Error::ReadDeadline => "DATABASE_TIMEOUT",
        Error::ReadUnavailable { .. } => "DATABASE_UNAVAILABLE",
        _ => "DATABASE_READ_FAILED",
    };
    AgentError::new(
        crate::registry::errors::Kind::Agent,
        code,
        "database",
        "Task query failed",
    )
}

fn invalid() -> AgentError {
    failure(Error::ReadFailed)
}

pub(in crate::registry) async fn select<T: serde::de::DeserializeOwned>(
    db: &Database,
    sql: &str,
    params: Object,
) -> Result<Vec<T>, AgentError> {
    let rows = read(db, sql, params).await?;
    serde_json::from_value(rows.into_json_value()).map_err(|_| invalid())
}

async fn read(db: &Database, sql: &str, params: Object) -> Result<Db, AgentError> {
    let mut result = db
        .read(Timeouts::default().request, |db| {
            #[cfg(feature = "test-utils")]
            crate::registry::requests::TASK_READS.with(|n| n.set(n.get() + 1));
            db.query(sql, params.clone())
        })
        .await
        .map_err(failure)?;
    result.pop().ok_or_else(invalid)
}

// Keep the owner and executor views disjoint. Only the owner view exposes task data.
const VISIBLE: &str =
    "initiator = $subject AND context.owner = owner AND context.initiator = $subject
    AND (parent = NONE OR (parent.owner = owner AND parent.initiator = $subject))";

fn source(params: &mut Object, id: Option<&str>) -> &'static str {
    if let Some(id) = id {
        params.insert("tid", id.to_owned());
        "type::record('agent_task', $tid)"
    } else {
        "agent_task"
    }
}

#[derive(Deserialize)]
struct Row {
    tid: String,
    cid: String,
    pid: Option<String>,
    created: u64,
}

impl RegisteredTask {
    pub(in crate::registry) fn read_stored(&self, command: &Command) -> bool {
        if !self.database_registration.get() {
            return false;
        }
        let terminal = self.outcome().is_some();
        // A failed write is a local outcome until reconciliation confirms it.
        if terminal
            && self
                .database_revision
                .get()
                .is_none_or(|head| head.status != self.status())
        {
            return false;
        }
        match command {
            Command::Field(_, "remaining" | "window") => false,
            Command::Field(_, "cancelStatus") if self.cancel_status.get() == Some("pending") => {
                false
            }
            Command::Memory(_, key) => !self.is_scratch(key),
            Command::Field(..) => true,
            Command::History(..) | Command::Approvals(..) | Command::ApprovalStatus(..) => true,
            Command::Subscribe(..) => terminal,
            Command::Next(_, Subscription::Archive { .. }) => true,
            _ => false,
        }
    }
}

impl Registry {
    pub(in crate::registry) async fn task_index(
        &self,
        caller: &Access,
        owner: &str,
        scope: &Scope,
        id: Option<&str>,
    ) -> Result<Vec<Info>, AgentError> {
        let Some((db, subject)) = self.context_database(owner, caller.initiator()) else {
            return Ok(Vec::new());
        };
        if id.is_some_and(|id| !valid_id(id)) {
            return Ok(Vec::new());
        }
        let mut params = Object::new();
        params.insert("owner", owner.to_owned());
        params.insert("subject", subject);
        let from = source(&mut params, id);
        let filter = match scope {
            Scope::Tasks => "",
            Scope::Context(cid) => {
                params.insert("cid", cid.clone());
                "AND context = type::record('agent_context', $cid)"
            }
            Scope::Children(pid) => {
                params.insert("pid", pid.clone());
                "AND parent = type::record('agent_task', $pid)"
            }
            Scope::Contexts => unreachable!(),
        };
        let sql = format!(
            "SELECT record::id(id) AS tid, record::id(context) AS cid,
            IF parent != NONE {{ record::id(parent) }} AS pid, time::millis(created_at) AS created
            FROM {from} WHERE owner = type::record('agent', $owner) AND {VISIBLE} {filter}
            ORDER BY created, tid"
        );
        let rows: Vec<Row> = select(db, &sql, params).await?;
        let agent = self.authorized(caller, owner, "view")?;
        let mut tasks = Vec::with_capacity(rows.len());
        for row in rows {
            if !valid_id(&row.tid)
                || !valid_id(&row.cid)
                || row.pid.as_deref().is_some_and(|p| !valid_id(p))
                || id.is_some_and(|id| id != row.tid)
            {
                return Err(invalid());
            }
            tasks.push(Info::Task {
                id: row.tid,
                context: row.cid,
                parent: row.pid,
                created_at: row.created,
                authority: agent.authority.clone(),
            });
        }
        Ok(tasks)
    }

    pub async fn task_for_executor(
        &self,
        executor: &str,
        initiator: &str,
        id: &str,
    ) -> Result<Option<Rc<RegisteredTask>>, AgentError> {
        let local = self.store.borrow().for_executor(executor, initiator, id);
        if let Some(task) = &local
            && task.database_registration.get()
            && self.system_database.is_some()
        {
            let subject = self.task_subject(task);
            let links = self.executor_tasks(executor, &subject, Some(id)).await?;
            if !matches!(links.as_slice(), [(owner, tid)] if owner == &task.task.owner_id && tid == id)
                || task.outcome().is_some()
            {
                return Ok(None);
            }
        }
        Ok(local)
    }

    pub async fn executor_tasks(
        &self,
        executor: &str,
        subject: &str,
        id: Option<&str>,
    ) -> Result<Vec<(String, String)>, AgentError> {
        let db = self.system_database.as_deref().ok_or_else(invalid)?;
        let mut params = Object::new();
        params.insert("executor", executor.to_owned());
        params.insert("subject", subject.to_owned());
        let from = source(&mut params, id);
        let sql = format!(
            "SELECT VALUE [record::id(owner), record::id(id)] FROM {from}
            WHERE executor = type::record('agent', $executor)
            AND executor_version.agent = executor AND {VISIBLE}"
        );
        select(db, &sql, params).await
    }

    pub(in crate::registry) async fn remote_context(
        &self,
        task: &RegisteredTask,
        endpoint: &str,
    ) -> Result<Option<String>, AgentError> {
        let db = self.system_database.as_deref().ok_or_else(invalid)?;
        let mut params = Object::new();
        params.insert("owner", task.task.owner_id.clone());
        params.insert("subject", self.task_subject(task));
        params.insert("executor", task.executor_id().to_owned());
        params.insert("cid", task.task.context_id.clone());
        params.insert("endpoint", endpoint.to_owned());
        let sql=format!("SELECT request.remote.context AS external, completion_seq FROM agent_task
            WHERE owner = type::record('agent',$owner) AND context = type::record('agent_context',$cid)
            AND executor = type::record('agent',$executor) AND {VISIBLE} AND status = 'completed'
            AND request.remote.endpoint = $endpoint AND request.remote.context != NULL
            AND request.remote.context != NONE ORDER BY completion_seq DESC LIMIT 1");
        #[derive(Deserialize)]
        struct Row {
            external: String,
        }
        Ok(select::<Row>(db, &sql, params)
            .await?
            .pop()
            .map(|r| r.external))
    }

    pub(in crate::registry) async fn dialogue(
        &self,
        task: &RegisteredTask,
    ) -> Result<Vec<Arc<inference::llm::Message>>, AgentError> {
        let db = self.system_database.as_deref().ok_or_else(invalid)?;
        let mut params = Object::new();
        params.insert("owner", task.task.owner_id.clone());
        params.insert("subject", self.task_subject(task));
        params.insert("tid", task.task.id.clone());
        params.insert("cid", task.task.context_id.clone());
        if let Some(cut) = task.prompt.borrow().history_until {
            params.insert("expected_cut", cut as i64);
        }
        // The first working transition fixed the boundary under the context lock.
        let sql = format!(
            "LET $dialog = type::record('agent_context', $cid);
            LET $identity = type::record('agent', $owner);
            LET $cut = SELECT VALUE history_seq FROM ONLY type::record('agent_task', $tid)
                WHERE owner = $identity AND executor = $identity AND context = $dialog
                AND status = 'working' AND {VISIBLE};
            IF $cut = NONE OR $cut < 0 OR ($expected_cut != NONE AND $cut != $expected_cut) {{ THROW 'Missing dialogue boundary' }};
            IF $cut = 0 {{ RETURN [] }};
            LET $turns = SELECT VALUE id FROM agent_task
                WHERE context = $dialog AND owner = $identity AND {VISIBLE}
                AND status = 'completed' AND completion_seq > 0 AND completion_seq <= $cut;
            SELECT task.completion_seq AS turn, seq, data.message AS message, attachments AS parts
            FROM agent_event WHERE task IN $turns AND context = $dialog
            AND kind = 'message' AND visibility = 'public' AND seq <= task.last_seq
            ORDER BY turn, seq"
        );
        let rows = objects(db, &sql, params).await?;
        rows.into_iter().map(dialogue_message).collect()
    }

    pub(in crate::registry) async fn visible_event(
        &self,
        caller: &Access,
        task: &RegisteredTask,
        id: &str,
    ) -> Result<Option<Arc<crate::Event>>, AgentError> {
        let t = &task.task;
        let command = Command::History(t.id.clone(), Some(id.to_owned()), false);
        if !task.read_stored(&command) {
            return Ok(task.position(id).and_then(|i| task.at(i)));
        }
        let Reply::Events(mut events) = self
            .read_stored_task(caller, &t.owner_id, &t.id, &command, Some(task))
            .await?
        else {
            unreachable!()
        };
        Ok(events.pop())
    }

    // Reading a previous run must never create an executable task or enqueue a second run.
    pub(in crate::registry) async fn read_stored_task(
        &self,
        caller: &Access,
        owner: &str,
        id: &str,
        command: &Command,
        local: Option<&RegisteredTask>,
    ) -> Result<Reply, AgentError> {
        let missing = || super::super::lifecycle::error("TASK_NOT_FOUND");
        let (db, subject) = self
            .context_database(owner, caller.initiator())
            .ok_or_else(missing)?;
        self.authorized(caller, owner, "view")?;
        let mut params = Object::new();
        params.insert("owner", owner.to_owned());
        params.insert("subject", subject);
        params.insert("tid", id.to_owned());
        let name = match command {
            Command::Memory(_, key) => {
                let sql = format!(
                    "SELECT revision, owner_version.settings.memory ?? [] AS bindings,
                        IF executor != NONE {{ record::id(executor) }} AS target,
                        executor_version.settings.memory ?? [] AS delegated
                     FROM type::record('agent_task', $tid)
                     WHERE owner = type::record('agent', $owner) AND {VISIBLE}
                        AND owner_version.agent = owner
                        AND (executor = NONE OR executor_version.agent = executor)
                        AND $key NOT IN (request.forgotten_memory ?? [])
                        AND type::record('memory', $key).state = 'active'"
                );
                params.insert("key", key.clone());
                let mut rows =
                    select::<crate::registry::recall::TaskBindings>(db, &sql, params).await?;
                let view = rows.pop().and_then(|row| {
                    local
                        .and_then(|task| self.attached_memory(task, caller, key, row.revision))
                        .or_else(|| row.resolve(self, caller, owner, key))
                });
                return Ok(Reply::Memory(view));
            }
            Command::Field(_, name) => *name,
            Command::Approvals(_, key) => {
                let items = approvals(db, params, local, key.as_deref()).await?;
                // Only the original live request can supply the private fields.
                let private = local
                    .into_iter()
                    .flat_map(|task| task.approval_info(caller, key.as_deref()))
                    .filter(|item| item.private.is_some())
                    .map(|item| (item.event.meta.id.clone(), item))
                    .collect::<std::collections::BTreeMap<_, _>>();
                return Ok(Reply::Approvals(
                    items
                        .into_iter()
                        .map(|item| ApprovalInfo {
                            event: item.event.clone(),
                            private: private
                                .get(&item.event.meta.id)
                                .filter(|p| p.event.data == item.event.data)
                                .and_then(|p| p.private.clone()),
                        })
                        .collect(),
                ));
            }
            Command::ApprovalStatus(_, key) => {
                let items = approvals(db, params, local, Some(key)).await?;
                let [item] = items.as_slice() else {
                    return Err(super::super::events::invalid_state());
                };
                return Ok(Reply::Field(Some(item.status.get().into())));
            }
            Command::History(_, event, messages) => {
                // Capture the unpublished tail before yielding. Private companions only count in DB seq.
                let mut pending = Vec::new();
                if let Some(task) = local {
                    let head = super::TaskRevision::current(task)?;
                    params.insert("through", head.last_seq() as i64);
                    for i in head.seq..task.len() {
                        let e = task.at(i).ok_or_else(invalid)?;
                        if (!messages || e.meta.kind == "message")
                            && event.as_ref().is_none_or(|id| id == &e.meta.id)
                        {
                            pending.push(e);
                        }
                    }
                }
                let rows = history(
                    db,
                    params,
                    event.as_deref(),
                    if *messages {
                        History::Messages
                    } else {
                        History::All
                    },
                    None,
                )
                .await?;
                if rows.is_empty()
                    && !pending.is_empty()
                    && self
                        .task_index(caller, owner, &Scope::Tasks, Some(id))
                        .await?
                        .is_empty()
                {
                    return Ok(Reply::Events(Vec::new()));
                }
                let mut events = rows
                    .into_iter()
                    .map(event_from_row)
                    .collect::<Result<Vec<_>, _>>()?;
                events.extend(pending);
                return Ok(Reply::Events(events));
            }
            Command::Subscribe(_, after, replay) => {
                return subscribe(db, params, id, after.as_deref(), *replay).await;
            }
            Command::Next(_, cursor) => {
                let Subscription::Archive {
                    task,
                    position,
                    end,
                } = cursor
                else {
                    return Err(crate::registry::errors::denied());
                };
                if task != id {
                    return Err(crate::registry::errors::denied());
                }
                if position >= end {
                    return Ok(Reply::Next(None));
                }
                let mut rows =
                    history(db, params, None, History::All, Some((*position, *end))).await?;
                let Some(row) = rows.pop() else {
                    return Ok(Reply::Next(None));
                };
                let Some(Db::Number(Number::Int(seq))) = row.get("seq") else {
                    return Err(invalid());
                };
                let cursor = Subscription::Archive {
                    task: task.clone(),
                    position: *seq,
                    end: *end,
                };
                return Ok(Reply::Next(Some((cursor, event_from_row(row)?))));
            }
            _ => return Err(missing()),
        };
        let field = match name {
            "contextId" => "record::id(context)",
            "parentId" => "IF parent != NONE { record::id(parent) }",
            "createdAt" => "time::millis(created_at)",
            "metadata" => "request.metadata",
            "priority" => "priority",
            "detached" => "request.detached",
            "status" => "status",
            "executorId" => "IF executor != NONE { record::id(executor) }",
            "remoteId" => "IF finished_at != NONE { request.remote.id }
                ELSE IF $state.task = id AND $state.revision = revision { $state.remote.id }",
            "remoteContextId" => "IF finished_at != NONE { request.remote.context }
                ELSE IF $state.task = id AND $state.revision = revision { $state.remote.context }",
            "cancelStatus" => "IF finished_at != NONE { request.remote.cancel }
                ELSE IF $state.task = id AND $state.revision = revision { $state.remote.cancel }",
            "limits" => "limits",
            "usage" => "usage",
            "result" => "IF status = 'completed' AND result_event.task = id
                AND result_event.context = context AND result_event.kind = 'final'
                AND result_event.visibility = 'public' { result_event.data }",
            "error" => "IF status IN ['failed', 'expired', 'rejected'] AND error_event.task = id
                AND error_event.context = context AND error_event.kind = 'error'
                AND error_event.visibility = 'public' AND error_event.data.fatal = true { error_event.data }",
            "startedAt" => "IF started_at != NONE { time::millis(started_at) }",
            "finishedAt" => "IF finished_at != NONE { time::millis(finished_at) }",
            _ => "NONE",
        };
        let sql = format!(
            "LET $state = type::record('agent_execution', $tid);
             SELECT revision, {field} AS val FROM type::record('agent_task', $tid)
             WHERE owner = type::record('agent', $owner) AND {VISIBLE}"
        );
        let mut rows: Vec<Value> = select(db, &sql, params).await?;
        let mut row = rows.pop().ok_or_else(missing)?;
        if let Some(task) = local {
            let head = super::TaskRevision::current(task)?;
            // Another session can see a commit before this registry receives its acknowledgement.
            if row["revision"].as_u64().ok_or_else(invalid)? > head.revision
                && (task.submitting()
                    || task.starting.get()
                    || task.changing.get()
                    || task.finishing.get())
            {
                return Ok(Reply::Field(task.property(name)));
            }
            if name == "usage"
                && task.outcome().is_none()
                && (head.seq < task.len() || task.status() == crate::Status::Working)
            {
                return Ok(Reply::Field(Some(task.usage())));
            }
        }
        let value = row.get_mut("val").map(Value::take).filter(|v| !v.is_null());
        if name == "cancelStatus" && value.as_ref().and_then(Value::as_str) == Some("pending") {
            // Live cancellation is handled locally. A stored pending request was interrupted.
            return Ok(Reply::Field(Some("unknown".into())));
        }
        match name {
            "metadata" if !value.as_ref().is_some_and(Value::is_object) => return Err(invalid()),
            "priority"
                if !value
                    .as_ref()
                    .and_then(Value::as_i64)
                    .is_some_and(|n| i32::try_from(n).is_ok()) =>
            {
                return Err(invalid());
            }
            "detached" if !value.as_ref().is_some_and(Value::is_boolean) => return Err(invalid()),
            "contextId" | "parentId" if name == "contextId" || value.is_some() => {
                if !value.as_ref().and_then(Value::as_str).is_some_and(valid_id) {
                    return Err(invalid());
                }
            }
            _ => {}
        }
        if name == "error"
            && let Some(data) = &value
        {
            let classes: Vec<String> =
                serde_json::from_value(data["classes"].clone()).map_err(|_| invalid())?;
            let error = AgentError::restore(&data["error"], &classes).map_err(|_| invalid())?;
            return Ok(Reply::TaskError(error));
        }
        Ok(Reply::Field(value))
    }
}

async fn approvals(
    db: &Database,
    mut params: Object,
    local: Option<&RegisteredTask>,
    key: Option<&str>,
) -> Result<Vec<Rc<Approval>>, AgentError> {
    if let Some(key) = key {
        params.insert("approval", key.to_owned());
    }
    if let Some(task) = local {
        params.insert(
            "through",
            super::TaskRevision::current(task)?.last_seq() as i64,
        );
    }
    let events = history(db, params, None, History::Approvals, None)
        .await?
        .into_iter()
        .map(event_from_row)
        .collect::<Result<Vec<_>, _>>()?;
    Approval::from_history(&events).map_err(|_| invalid())
}

async fn subscribe(
    db: &Database,
    mut params: Object,
    task: &str,
    after: Option<&str>,
    replay: bool,
) -> Result<Reply, AgentError> {
    let (position, filter) = if let Some(id) = after {
        params.insert("eid", id.to_owned());
        (
            "$anchor.seq",
            "AND $anchor.task = id AND $anchor.context = context
            AND $anchor.visibility = 'public' AND $anchor.seq > 0 AND $anchor.seq <= last_seq",
        )
    } else {
        (if replay { "0" } else { "last_seq" }, "")
    };
    let sql = format!(
        "LET $anchor = IF $eid != NONE {{ type::record('agent_event', $eid) }};
        SELECT VALUE [{position}, last_seq] FROM type::record('agent_task', $tid)
        WHERE owner = type::record('agent', $owner) AND {VISIBLE} {filter}"
    );
    let rows: Vec<(i64, i64)> = select(db, &sql, params).await?;
    Ok(Reply::Subscribed(rows.into_iter().next().map(
        |(position, end)| Subscription::Archive {
            task: task.to_owned(),
            position,
            end,
        },
    )))
}

// Recovery alone can read private companions. Archive queries below always filter them out.
pub(super) async fn queued_events(
    db: &Database,
    owner: &str,
    subject: &str,
    tid: &str,
    revision: u64,
) -> Result<Vec<(bool, Arc<crate::Event>)>, AgentError> {
    let mut params = Object::new();
    params.insert("owner", owner.to_owned());
    params.insert("subject", subject.to_owned());
    params.insert("tid", tid.to_owned());
    params.insert("revision", revision as i64);
    let sql = format!(
        "SELECT {{id:record::id(id), type:kind, timestamp:time::millis(timestamp),
        agentId:record::id(agent), contextId:record::id(context), taskId:record::id(task)}} AS meta,
        seq, visibility, data, attachments AS parts FROM agent_event
        WHERE task IN (SELECT VALUE id FROM type::record('agent_task', $tid)
            WHERE owner = type::record('agent', $owner) AND revision = $revision AND {VISIBLE})
        AND context = task.context ORDER BY seq"
    );
    objects(db, &sql, params).await?.into_iter().enumerate().map(|(index, row)| {
        if !matches!(row.get("seq"), Some(Db::Number(Number::Int(seq))) if *seq == (index + 1) as i64) {
            return Err(invalid());
        }
        let private = match row.get("visibility") {
            Some(Db::String(s)) if s == "internal" => true,
            Some(Db::String(s)) if s == "public" => false,
            _ => return Err(invalid()),
        };
        Ok((private, event_from_row(row)?))
    }).collect()
}

enum History {
    All,
    Messages,
    Approvals,
    Published,
}

pub(super) async fn published_events(
    db: &Database,
    params: Object,
) -> Result<Vec<Arc<crate::Event>>, AgentError> {
    history(db, params, None, History::Published, None)
        .await?
        .into_iter()
        .map(event_from_row)
        .collect()
}

async fn history(
    db: &Database,
    mut params: Object,
    event: Option<&str>,
    selection: History,
    next: Option<(i64, i64)>,
) -> Result<Vec<Object>, AgentError> {
    let from = if let Some(id) = event {
        params.insert("eid", id.to_owned());
        "type::record('agent_event', $eid)"
    } else {
        "agent_event"
    };
    let (filter, parts) = match selection {
        History::Messages => ("AND kind = 'message'", "[]"),
        History::All => ("", "attachments"),
        History::Approvals => (
            "AND ((kind IN ['approvalRequired','approvalGranted','approvalRejected','approvalExpired']
                AND ($approval = NONE OR data.approvalId = $approval))
                OR (kind = 'status' AND data.status IN ['canceled','failed','rejected','expired']))",
            "[]",
        ),
        History::Published => (
            "AND (kind = 'final' OR (kind = 'artifact' AND data.action = 'published'))",
            "[]",
        ),
    };
    let tail = if let Some((position, end)) = next {
        params.insert("position", position);
        params.insert("end", end);
        "AND seq > $position AND seq <= $end ORDER BY seq LIMIT 1"
    } else {
        "ORDER BY seq"
    };
    let sql = format!(
        "SELECT {{id:record::id(id), type:kind, timestamp:time::millis(timestamp),
        agentId:record::id(agent), contextId:record::id(context), taskId:record::id(task)}} AS meta, seq,
        data, {parts} AS parts FROM {from}
        WHERE task IN (SELECT VALUE id FROM type::record('agent_task', $tid)
            WHERE owner = type::record('agent', $owner) AND {VISIBLE})
        AND visibility = 'public' AND context = task.context AND seq <= ($through ?? task.last_seq)
        {filter} {tail}"
    );
    objects(db, &sql, params).await
}

pub(super) async fn objects(
    db: &Database,
    sql: &str,
    params: Object,
) -> Result<Vec<Object>, AgentError> {
    let Db::Array(rows) = read(db, sql, params).await? else {
        return Err(invalid());
    };
    rows.into_vec()
        .into_iter()
        .map(|row| match row {
            Db::Object(row) => Ok(row),
            _ => Err(invalid()),
        })
        .collect()
}

fn attachments(row: &mut Object) -> Result<Vec<(String, Arc<Vec<u8>>)>, AgentError> {
    let Some(Db::Array(parts)) = row.remove("parts") else {
        return Err(invalid());
    };
    let mut attachments = Vec::with_capacity(parts.len());
    for part in parts.into_vec() {
        let Db::Object(mut part) = part else {
            return Err(invalid());
        };
        let (Some(Db::String(field)), Some(Db::Bytes(bytes))) =
            (part.remove("field"), part.remove("data"))
        else {
            return Err(invalid());
        };
        attachments.push((field, Arc::new(Vec::from(bytes.into_inner()))));
    }
    Ok(attachments)
}

fn dialogue_message(mut row: Object) -> Result<Arc<inference::llm::Message>, AgentError> {
    let message = row.remove("message").ok_or_else(invalid)?.into_json_value();
    decode_message(&message, attachments(&mut row)?)
}

pub(super) fn decode_message(
    message: &Value,
    parts: Vec<(String, Arc<Vec<u8>>)>,
) -> Result<Arc<inference::llm::Message>, AgentError> {
    use inference::llm::{Message, Part};
    let role = message["role"].as_str().ok_or_else(invalid)?;
    let mut media = parts.into_iter();
    let message = match (role, &message["content"]) {
        ("user" | "assistant", Value::String(text)) => Message::Text {
            role: role.into(),
            content: text.clone(),
        },
        ("user", Value::Array(parts)) if !parts.is_empty() => {
            let mut content = Vec::with_capacity(parts.len());
            for part in parts {
                let kind = part["type"].as_str().ok_or_else(invalid)?;
                content.push(match kind {
                    "text" => Part::Text(part["text"].as_str().ok_or_else(invalid)?.into()),
                    "image" | "audio" | "video" => {
                        let (field, data) = media.next().ok_or_else(invalid)?;
                        if part["field"] != field || data.is_empty() {
                            return Err(invalid());
                        }
                        Part::Media {
                            kind: kind.into(),
                            mime_type: part["mimeType"].as_str().ok_or_else(invalid)?.into(),
                            data,
                        }
                    }
                    _ => return Err(invalid()),
                });
            }
            Message::UserParts(content)
        }
        _ => return Err(invalid()),
    };
    if media.next().is_some() {
        return Err(invalid());
    }
    Ok(Arc::new(message))
}

fn event_from_row(mut row: Object) -> Result<Arc<crate::Event>, AgentError> {
    let attachments = attachments(&mut row)?;
    let mut data = row.remove("data").ok_or_else(invalid)?.into_json_value();
    let meta: crate::Metadata =
        serde_json::from_value(row.remove("meta").ok_or_else(invalid)?.into_json_value())
            .map_err(|_| invalid())?;
    if meta.kind == "error" {
        data.as_object_mut().ok_or_else(invalid)?.remove("classes");
    } else if !crate::reserved(&meta.kind) {
        data = data.get_mut("value").ok_or_else(invalid)?.take();
    }
    Ok(Arc::new(crate::Event {
        meta,
        data,
        attachments,
    }))
}
