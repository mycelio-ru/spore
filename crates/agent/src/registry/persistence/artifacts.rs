use super::{ContextBinding, Registry, queries, writes};
use crate::{
    registry::errors::AgentError,
    registry::{
        artifacts::{Attachment, Storage, Version},
        events::{self, RegisteredTask},
        store::{Record, valid_id},
    },
};
use database::{Database, Object, Value};
use serde::Deserialize;
use serde_json::json;
use std::{collections::BTreeMap, rc::Rc, sync::Arc};

#[derive(Deserialize)]
struct Counter {
    name: String,
    last_version: usize,
}

fn definition(v: &Version, storage: &Storage) -> serde_json::Value {
    let f = &v.file;
    let mode = match &v.source {
        Record::Context(c) => c.concurrency,
        Record::Task(t) => t.concurrency,
    };
    json!({
        "owner":v.owner,"context":v.context,"id":f.id,"name":f.name,"number":v.number,
        "mode":mode.as_str(),"task_id":v.task_id,"at":v.created_at,"sequence":v.sequence,"mime":f.mime_type,"size":f.size,
        "checksum":f.checksum,"metadata":f.metadata,
        "location":{"volume":storage.volume_id.as_deref().unwrap_or_default(),"path":storage.path(&f.id)}
    })
}

// A tool publication can be dropped on cancellation while the database is replying.
struct Publication<'a>(&'a Registry, &'a RegisteredTask);

impl Drop for Publication<'_> {
    fn drop(&mut self) {
        let Self(registry, task) = self;
        task.changing.set(false);
        let store = registry.store.borrow();
        if task.finishing.get() {
            store.stop_ready.notify_one();
        }
        store.wake.notify_one();
    }
}

// All immutable fields must agree with the handle before exposing the file.
const VERSIONS: &str = "SELECT file_id AS id, artifact.context.initiator AS subject,
    artifact.context.concurrency AS mode, record::id(artifact.context) AS context,
    record::id(artifact.context.owner) AS owner,
    IF task != NONE { record::id(task) } ELSE { NULL } AS task_id,
    artifact.name AS name, version AS number, time::millis(created_at) AS at,
    sequence, size, mime_type AS mime, metadata, checksum, content_ref AS location, pinned
    FROM agent_artifact_version
    WHERE file_id = record::id(id) AND version >= 0 AND version <= artifact.last_version
    AND (task=NONE OR !record::exists(task) OR (task.context=artifact.context
        AND task.owner=artifact.context.owner AND task.initiator=artifact.context.initiator
        AND (task.parent=NONE OR (task.parent.owner=task.owner AND task.parent.initiator=task.initiator))))";

#[derive(Default)]
pub(in crate::registry) struct VersionFilter<'a> {
    pub task: Option<&'a str>,
    pub name: Option<&'a str>,
    pub number: Option<u64>,
    pub file: Option<&'a str>,
}

impl Registry {
    pub(super) async fn restore_versions(&self, db: &Database) -> crate::Result<()> {
        let mut tracked = Vec::new();
        for (owner, agent) in self.agents.iter() {
            let storage = &agent.artifacts;
            let Some(volume) = &storage.volume_id else {
                continue;
            };
            let indexed = self.store.borrow().catalogs.contains_key(owner);
            if indexed || storage.policy != Default::default() {
                tracked.push(owner);
            }
            // The volume catalog already accounts for the configured agent, but never for its forks.
            let mut params = Object::new();
            params.insert("owner", owner.clone());
            params.insert("volume", volume.clone());
            params.insert("prefix", storage.path(""));
            params.insert("indexed", indexed);
            #[derive(Deserialize)]
            struct Usage {
                used: usize,
                latest: u64,
            }
            // GROUP ALL would return -Infinity for max(sequence) on an empty volume.
            const USAGE:&str="LET $shared=(SELECT VALUE agent FROM agent_version
                    WHERE agent.kind='temporary' AND version=agent.current_version AND settings.source=$owner);
                SELECT content_ref.volume, math::sum(size) AS used, math::max(sequence) AS latest
                FROM agent_artifact_version WHERE content_ref.volume=$volume AND content_ref.path=$prefix+file_id
                AND ((!$indexed AND artifact.context.owner=type::record('agent',$owner))
                    OR artifact.context.owner IN $shared)
                GROUP BY content_ref.volume";
            let totals: Vec<Usage> = queries::select(db, USAGE, params).await?;
            if let Some(total) = totals.first() {
                if total.latest > 1 << 53 {
                    return Err(crate::Error::ArtifactSequence);
                }
                storage.account(total.used)?;
                let mut store = self.store.borrow_mut();
                store.artifact_sequence = store.artifact_sequence.max(total.latest);
            }
        }
        if !self
            .agents
            .values()
            .any(|a| a.artifacts.volume_id.is_some())
        {
            return Ok(());
        }
        // Only live inputs/outputs, configured retention and existing volume catalogs need guards at startup.
        let mut params = Object::new();
        params.insert("owners", json!(tracked));
        let sql = format!(
            "LET $jobs=(SELECT VALUE task FROM agent_execution);
            LET $attached=array::flatten((SELECT VALUE inputs FROM agent_execution));
            {VERSIONS} AND content_ref.volume != '' AND
            (record::id(artifact.context.owner) IN $owners OR task IN $jobs OR id IN $attached)
            ORDER BY sequence"
        );
        let rows: Vec<serde_json::Value> = queries::select(db, &sql, params).await?;
        self.version_handles(rows)?;
        Ok(())
    }

    fn version_handles(
        &self,
        rows: Vec<serde_json::Value>,
    ) -> Result<Vec<Rc<Version>>, AgentError> {
        let mut store = self.store.borrow_mut();
        let mut result = Vec::with_capacity(rows.len());
        for mut row in rows {
            let (Some(owner), Some(subject), Some(cid), Some(fid)) = (
                row["owner"].as_str(),
                row["subject"].as_str(),
                row["context"].as_str(),
                row["id"].as_str(),
            ) else {
                continue;
            };
            let Ok(agent) = self.live(owner) else {
                continue;
            };
            let storage = &agent.artifacts;
            let sequence = row["sequence"].as_u64().ok_or_else(events::invalid_state)?;
            let indexed = store.catalogs.contains_key(owner);
            let list = store.artifacts.entry(cid.into()).or_default();
            let index = list.partition_point(|v| v.sequence < sequence);
            let version = if let Some(v) = list.get(index).filter(|v| v.sequence == sequence) {
                if v.file.id != fid {
                    // Temporary volumes do not survive restart and may reuse sequence numbers.
                    if row["location"]["volume"] == "" {
                        continue;
                    }
                    return Err(crate::registry::artifacts::error("ARTIFACT_CORRUPT"));
                }
                if !v.available() {
                    continue;
                }
                v.clone()
            } else {
                if indexed {
                    continue;
                }
                let Ok(who) = store.restore_subject(subject) else {
                    continue;
                };
                let Some(v) = storage.input_version(&who, &row, u32::MAX) else {
                    continue;
                };
                if !v.file.metadata.is_object()
                    || v.file.name.is_empty()
                    || v.task_id.as_deref().is_some_and(|id| !valid_id(id))
                    || (v.number as u64) >= 1 << 53
                    || !(1..=1 << 53).contains(&v.sequence)
                {
                    continue;
                }
                let list = store.artifacts.entry(cid.into()).or_default();
                list.insert(index, v.clone());
                v
            };
            store
                .database_contexts
                .entry(cid.into())
                .or_insert_with(|| ContextBinding::new(subject.into(), false));
            let pinned = row["pinned"] == true;
            let fields = row.as_object_mut().unwrap();
            fields.remove("subject");
            fields.remove("pinned");
            if row != definition(&version, storage) {
                return Err(crate::registry::artifacts::error("ARTIFACT_CORRUPT"));
            }
            version.pinned.set(pinned);
            result.push(version);
        }
        Ok(result)
    }

    pub(in crate::registry) async fn read_versions(
        &self,
        db: &Database,
        owner: &str,
        subject: &str,
        cid: &str,
        filter: VersionFilter<'_>,
    ) -> Result<Vec<Rc<Version>>, AgentError> {
        let VersionFilter {
            task,
            name,
            number,
            file,
        } = filter;
        let mut params = Object::new();
        params.insert("owner", owner.to_owned());
        params.insert("subject", subject.to_owned());
        params.insert("cid", cid.to_owned());
        let mut sql = format!("{VERSIONS} AND artifact.context=type::record('agent_context',$cid)
            AND artifact.context.owner=type::record('agent',$owner) AND artifact.context.initiator=$subject");
        if let Some(tid) = task {
            params.insert("tid", tid.to_owned());
            sql.push_str(
                " AND task=type::record('agent_task',$tid) AND task.context=artifact.context",
            );
        }
        if let Some(name) = name {
            params.insert("name", name.to_owned());
            sql.push_str(" AND artifact=type::record('agent_artifact',[type::record('agent_context',$cid),$name]) AND artifact.name=$name");
        }
        if let Some(n) = number {
            let Ok(n) = i64::try_from(n) else {
                return Ok(Vec::new());
            };
            params.insert("number", n);
            sql.push_str(" AND version=$number");
        }
        if let Some(file) = file {
            params.insert("fid", file.to_owned());
            sql.push_str(" AND id=type::record('agent_artifact_version',$fid)");
        }
        sql.push_str(" ORDER BY sequence");
        let rows = queries::select(db, &sql, params).await?;
        self.version_handles(rows)
    }

    pub(super) async fn restore_attachments(
        &self,
        caller: &crate::access::Access,
        inputs: &[serde_json::Value],
    ) -> Option<Vec<Attachment>> {
        let mut result = Vec::with_capacity(inputs.len());
        for saved in inputs {
            let owner = saved["owner"].as_str()?;
            let agent = self.agents.get(owner)?;
            if !self.can_access_agent(caller, owner, agent, "view")
                || !caller.owns(caller.initiator(), owner, "view")
            {
                return None;
            }
            let data = self
                .store
                .borrow()
                .artifacts
                .get(saved["context"].as_str()?)?
                .iter()
                .find(|v| saved["id"] == v.file.id)?
                .data
                .clone();
            let version = self.resolve_version(caller, &data).ok()?;
            if !self.store.borrow().catalogs.contains_key(owner) {
                if version.file.size > agent.limits.max_artifact_bytes as usize {
                    return None;
                }
                version.file.clone().read_async().await.ok()?;
            }
            if definition(&version, &agent.artifacts) != *saved {
                return None;
            }
            result.push(Attachment::new(version));
        }
        Some(result)
    }

    pub(in crate::registry) async fn artifact_counters(
        &self,
        db: &Database,
        cid: &str,
        owner: &str,
        subject: &str,
        names: Vec<&str>,
    ) -> Result<BTreeMap<String, usize>, AgentError> {
        let mut params = Object::new();
        params.insert("cid", cid.to_owned());
        params.insert("owner", owner.to_owned());
        params.insert("subject", subject.to_owned());
        params.insert("names", json!(names));
        let counters: Vec<Counter> = queries::select(db,
            "SELECT name, last_version FROM agent_artifact WHERE context = type::record('agent_context',$cid)
             AND context.owner = type::record('agent',$owner) AND context.initiator = $subject AND name IN $names",
             params).await?;
        counters
            .into_iter()
            .map(|c| {
                let next = c
                    .last_version
                    .checked_add(1)
                    .filter(|n| (*n as u64) < (1 << 53))
                    .ok_or_else(events::invalid_state)?;
                Ok((c.name, next))
            })
            .collect()
    }

    pub(in crate::registry) async fn delete_versions(
        &self,
        versions: Vec<serde_json::Value>,
    ) -> Result<(), AgentError> {
        let db = self.system_database.as_deref().expect("durable artifacts");
        let mut params = Object::new();
        params.insert("versions", serde_json::Value::Array(versions));
        let confirm="RETURN $versions.all(|$v| {
            LET $intent=type::record('agent_artifact_pending',$v.id);
            RETURN !record::exists(type::record('agent_artifact_version',$v.id)) AND
                ($v.location.volume='' OR ($intent.phase='discarding' AND $intent.checksum=$v.checksum
                AND $intent.path=$v.location.path AND $intent.volume=$v.location.volume));
        })";
        writes::commit_checked(
            db,
            include_str!("../../../asset/persistence/delete_artifacts.surql"),
            params.clone(),
            confirm,
            params,
        )
        .await
    }

    pub(in crate::registry) async fn persist_artifacts(
        &self,
        db: &Database,
        subject: String,
        storage: &Storage,
        versions: &[Rc<Version>],
        task: Option<&Rc<RegisteredTask>>,
        action: &str,
        reply: Option<&serde_json::Value>,
    ) -> Result<(), AgentError> {
        let first = &versions[0];
        let mut params = Object::new();
        params.insert("cid", first.context.clone());
        params.insert("owner", first.owner.clone());
        params.insert(
            "catalog",
            self.store.borrow().catalogs.contains_key(&first.owner),
        );
        params.insert("subject", subject);
        let write_id = uuid::Uuid::new_v4();
        params.insert("write_id", write_id.to_string());
        let pin = matches!(action, "pinned" | "unpinned");
        if pin {
            params.insert("pin", action == "pinned");
        }
        let parts: Vec<_> = versions.iter().map(|v| definition(v, storage)).collect();
        params.insert("versions", json!(parts));
        let mut check = Object::new();
        check.insert("versions", serde_json::Value::Array(parts));
        if pin {
            check.insert("pin", action == "pinned");
            if let Some(t) = task {
                check.insert("tid", t.task.id.clone());
                check.insert("write_id", params.get("write_id").unwrap().clone());
            }
        }
        // A new file UUID identifies one publication, even if the task has since advanced.
        const CONFIRM: &str = "RETURN $versions.all(|$v| {
            LET $saved = type::record('agent_artifact_version', $v.id);
            RETURN $saved.file_id = $v.id AND $saved.version = $v.number AND $saved.checksum = $v.checksum
                AND $saved.content_ref = $v.location
                AND ($pin = NONE OR ($saved.pinned = $pin AND ($tid = NONE OR $saved.task.last_write = $write_id)));
        })";
        let chain = task.map(|t| self.store.borrow().lineage(t));
        let _usage = match &chain {
            Some(chain) => Some(
                chain[0]
                    .usage_write
                    .get_or_init(Default::default)
                    .lock()
                    .await,
            ),
            None => None,
        };
        let mut events = Vec::new();
        let mut revision = None;
        let _publication;
        if let (Some(task), Some(chain)) = (task, &chain) {
            // The generation owns the next event number for its usage report.
            if task.outcome().is_some() || task.generation.get().is_some() {
                return Err(events::invalid_state());
            }
            self.store
                .borrow()
                .check_event_space(task, versions.len())?;
            for v in versions {
                events.push(Arc::new(crate::Event {
                    meta: task.meta_at(
                        "artifact",
                        if pin { events::now() } else { v.created_at },
                        task.len() + events.len() + 1,
                    ),
                    data: v.event_data(action),
                    attachments: vec![],
                }));
            }
            let ((op, _), next) = self.transition_row(chain, task.status(), &events, None)?;
            if let Some(reply) = reply {
                params.insert("remote_reply", reply.clone());
            }
            params.insert("op", Value::Object(op));
            task.changing.set(true);
            _publication = Publication(self, task);
            revision = Some(next);
        }
        writes::commit_checked(
            db,
            include_str!("../../../asset/persistence/artifacts.surql"),
            params,
            CONFIRM,
            check,
        )
        .await?;
        if let (Some(t), Some(next)) = (task, revision) {
            next.publish(t, write_id);
            t.publish_events(events);
        }
        Ok(())
    }
}
