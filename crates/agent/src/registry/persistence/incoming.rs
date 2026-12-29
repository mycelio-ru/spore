use super::{Agent, queries};
use crate::registry::errors::AgentError;
use crate::registry::{
    Registry, a2a,
    artifacts::Upload,
    events::{self, Outcome, RegisteredTask},
    requests::{Command, Reply},
    store::{Store, valid_id},
};
use database::{Database, Object, Value, params::shared_bytes};
use serde::Deserialize;
use std::{rc::Rc, sync::Arc};

fn scope(owner: &str, subject: &str) -> Object {
    let mut params = Object::new();
    params.insert("owner", owner.to_owned());
    params.insert("subject", subject.to_owned());
    params
}

pub(super) fn registration(params: &mut Object, task: &RegisteredTask, mid: &str) {
    params.insert("mid", mid.to_owned());
    params.insert(
        "modes",
        serde_json::json!(task.output_modes.get().cloned().unwrap_or_default()),
    );
    if let Some(alias) = task.client_context.get() {
        params.insert("alias", alias.clone());
    }
    if let Some(digest) = task.upload_digest.get() {
        params.insert("digest", shared_bytes(Arc::new(digest.to_vec())));
        let files: Vec<_> = Upload::capture(task)
            .into_iter()
            .map(|file| {
                let mut item = Object::new();
                item.insert("id", file.id);
                item.insert("name", file.name);
                item.insert("mime", file.mime_type);
                item.insert("data", shared_bytes(file.bytes));
                Value::Object(item)
            })
            .collect();
        params.insert("uploads", Value::Array(files.into()));
    }
}

pub(in crate::registry) async fn context(
    db: &Database,
    owner: &str,
    subject: &str,
    alias: &str,
) -> Result<Option<String>, AgentError> {
    let mut params = scope(owner, subject);
    params.insert("alias", alias.to_owned());
    let mut rows = queries::select(db, "SELECT VALUE record::id(context) FROM a2a_context
        WHERE owner = type::record('agent',$owner) AND initiator = $subject AND client_context_id = $alias", params).await?;
    Ok(rows.pop())
}

#[derive(Deserialize)]
pub(in crate::registry) struct Prior {
    pub tid: Option<String>,
    pub initial: Option<bool>,
    pub matches: Option<bool>,
}

pub(in crate::registry) async fn prior(
    db: &Database,
    owner: &str,
    subject: &str,
    mid: &str,
    text: &str,
    digest: Option<[u8; 32]>,
) -> Result<Option<Prior>, AgentError> {
    let mut params = scope(owner, subject);
    params.insert("mid", mid.to_owned());
    params.insert("text", text.to_owned());
    if let Some(digest) = digest {
        params.insert("digest", shared_bytes(Arc::new(digest.to_vec())));
    }
    let mut rows = queries::select(db, "SELECT
        IF retired_task_id = NONE AND task != NONE AND task.owner = owner AND task.initiator = initiator
            AND task.parent = NONE AND task.context.owner = owner AND task.context.initiator = initiator
            AND event.task.owner = owner AND event.task.initiator = initiator AND event.context = event.task.context
            AND event.kind = 'message' AND event.visibility = 'public' AND event.data.message.role = 'user'
            { record::id(task) } AS tid,
        (event = task.request.input_event) AS initial,
        (event.data.message.content = $text AND upload_digest = $digest) AS matches
        FROM a2a_incoming WHERE owner = type::record('agent',$owner) AND initiator = $subject AND message_id = $mid", params).await?;
    Ok(rows.pop())
}

pub(super) async fn restore(
    db: &Database,
    store: &Store,
    owner: &Agent,
    task: &RegisteredTask,
    subject: &str,
    mid: &str,
) -> Result<bool, AgentError> {
    let mut params = scope(&task.task.owner_id, subject);
    params.insert("mid", mid.to_owned());
    params.insert("tid", task.task.id.clone());
    let Some(mut row) = queries::objects(db, "SELECT output_modes, upload_digest, task.request.uploads AS files
        FROM a2a_incoming WHERE owner = type::record('agent',$owner) AND initiator = $subject AND message_id = $mid
        AND task = type::record('agent_task',$tid) AND event = task.request.input_event AND retired_task_id = NONE",params).await?.pop() else {
        return Ok(false);
    };
    let Some(Value::Array(modes)) = row.remove("output_modes") else {
        return Ok(false);
    };
    let Some(modes) = modes
        .into_vec()
        .into_iter()
        .map(|v| match v {
            Value::String(s) if a2a::files::media_type(&s) => Some(s),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(false);
    };
    if !modes.is_empty() {
        let _ = task.output_modes.set(modes);
    }
    let mut files = Vec::new();
    if let Some(Value::Array(items)) = row.remove("files") {
        for item in items.into_vec() {
            let Value::Object(mut file) = item else {
                return Ok(false);
            };
            let (
                Some(Value::String(id)),
                Some(Value::String(name)),
                Some(Value::String(mime_type)),
                Some(Value::Bytes(data)),
            ) = (
                file.remove("id"),
                file.remove("name"),
                file.remove("mime"),
                file.remove("data"),
            )
            else {
                return Ok(false);
            };
            if !valid_id(&id) || !a2a::files::filename(&name) || !a2a::files::media_type(&mime_type)
            {
                return Ok(false);
            }
            files.push(Upload {
                id,
                name,
                mime_type,
                bytes: Arc::new(Vec::from(data.into_inner())),
            });
        }
    }
    match (Upload::digest(&files), row.remove("upload_digest")) {
        (None, None | Some(Value::None)) => (),
        (Some(digest), Some(Value::Bytes(bytes))) if bytes.as_ref() == digest => {
            if store.attach_uploads(task, owner, files).is_err() {
                return Ok(false);
            }
            let _ = task.upload_digest.set(digest);
        }
        _ => return Ok(false),
    }
    Ok(true)
}

#[derive(Deserialize)]
struct Publication {
    context_id: String,
    alias: Option<String>,
    mode: crate::Concurrency,
    modes: Vec<String>,
    created: u64,
    status: crate::Status,
    text: String,
    result_id: Option<String>,
}

impl Registry {
    // A read-only view for rendering. Never enqueue it or add it to the live task index.
    pub(in crate::registry) async fn archived_publication(
        &self,
        owner: &str,
        caller: &crate::access::Access,
        id: &str,
    ) -> Result<Option<Rc<RegisteredTask>>, AgentError> {
        let Some((db, subject)) = self.context_database(owner, caller.initiator()) else {
            return Ok(None);
        };
        let mut params = scope(owner, &subject);
        params.insert("tid", id.to_owned());
        self.authorized(caller, owner, "view")?;
        let sql = "SELECT record::id(task.context) AS context_id,
            task.request.client_context AS alias, task.context.concurrency AS mode,
            output_modes AS modes, time::millis(task.created_at) AS created, task.status AS status,
            event.data.message.content AS text,
            IF task.status = 'completed' { record::id(task.result_event) } AS result_id
            FROM a2a_incoming WHERE task = type::record('agent_task',$tid)
            AND owner = type::record('agent',$owner) AND initiator = $subject AND retired_task_id = NONE
            AND task.owner = owner AND task.initiator = initiator AND task.parent = NONE AND task.finished_at != NONE
            AND task.context.owner = owner AND task.context.initiator = initiator
            AND message_id = task.request.a2a AND event = task.request.input_event
            AND event.task = task AND event.context = task.context AND event.kind = 'message'
            AND event.visibility = 'public' AND event.data.message.role = 'user'";
        let Some(row) = queries::select::<Publication>(db, sql, params.clone())
            .await?
            .pop()
        else {
            return Ok(None);
        };
        let mut task = RegisteredTask::new(
            crate::Task {
                id: id.into(),
                owner_id: owner.into(),
                initiator: caller.initiator().into(),
                context_id: row.context_id.clone(),
                parent_id: None,
                created_at: row.created,
                limits: self.agents[owner].limits,
                request: Arc::new(a2a::request(inference::llm::Message::Text {
                    role: "user".into(),
                    content: row.text,
                })),
                tools: vec![],
            },
            row.mode,
            vec![],
        );
        if let Some(alias) = row.alias {
            let _ = task.client_context.set(alias);
        }
        let outcome = match row.status {
            crate::Status::Completed => {
                let mut events = queries::published_events(db, params).await?;
                let result = events
                    .pop()
                    .filter(|e| {
                        e.meta.kind == "final" && Some(&e.meta.id) == row.result_id.as_ref()
                    })
                    .ok_or_else(events::invalid_state)?;
                if !row.modes.is_empty() && !events.is_empty() {
                    self.read_versions(
                        db,
                        owner,
                        &subject,
                        &row.context_id,
                        super::VersionFilter {
                            task: Some(id),
                            ..Default::default()
                        },
                    )
                    .await?;
                    task.restore_events(events)
                        .map_err(|_| events::invalid_state())?;
                    let _ = task.output_modes.set(row.modes);
                    let mut store = self.store.borrow_mut();
                    store.archived_tickets.retain(|_, tickets| {
                        Rc::strong_count(tickets) > 1
                            || tickets
                                .borrow()
                                .values()
                                .any(|(at, _)| at.elapsed() < a2a::files::LINK_TTL)
                    });
                    task.download_tickets =
                        store.archived_tickets.entry(id.into()).or_default().clone();
                }
                Outcome::Completed(result)
            }
            crate::Status::Canceled => Outcome::Canceled,
            crate::Status::Failed | crate::Status::Rejected | crate::Status::Expired => {
                let Reply::TaskError(error) = self
                    .read_stored_task(caller, owner, id, &Command::Field(id.into(), "error"), None)
                    .await?
                else {
                    return Err(events::invalid_state());
                };
                Outcome::Failed(row.status, error)
            }
            _ => return Err(events::invalid_state()),
        };
        task.restore_outcome(outcome);
        Ok(Some(Rc::new(task)))
    }
}
