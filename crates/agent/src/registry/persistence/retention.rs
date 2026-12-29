use super::{Registry, queries, writes};
use crate::registry::errors::AgentError;
use crate::registry::{artifacts::Version, events, recovery::Member, store::valid_id};
use database::Object;
use serde_json::json;
use std::{collections::BTreeSet, rc::Rc};

// Read only tree membership and retention metadata, including archived and disposed owners.
const TASKS: &str = "LET $blocked = SELECT VALUE task FROM memory_extraction
        WHERE state NOT IN ['completed','failed','canceled'];
    LET $calls = SELECT VALUE task FROM agent_call WHERE state NOT IN ['completed','failed','canceled'];
    SELECT record::id(id) AS tid, record::id(owner) AS owner, revision,
        IF parent != NONE { record::id(parent) } AS parent,
        IF owner.kind='temporary' { owner_version.settings.source } AS source,
        time::millis(created_at) AS created,
        IF finished_at != NONE AND status IN ['completed','failed','expired','rejected','canceled']
            AND request.extractions = NONE AND id NOT IN $blocked AND id NOT IN $calls AND !record::exists(type::record('agent_execution',record::id(id)))
            AND (completion_seq=NONE OR array::len(SELECT id FROM agent_task WHERE context=$parent.context
                AND finished_at=NONE AND history_seq >= $parent.completion_seq LIMIT 1)=0)
            { time::millis(finished_at) } AS finished
    FROM agent_task WHERE record::id(owner) IN $owners
        OR (owner.kind='temporary' AND owner_version.settings.source IN $owners)";

impl Registry {
    // A protected version must not prevent unrelated expired files from being collected.
    pub(in crate::registry) async fn filter_retained_versions(
        &self,
        items: &mut Vec<Rc<Version>>,
    ) -> Result<(), AgentError> {
        let Some(db) = self.system_database.as_deref() else {
            return Ok(());
        };
        let ids: Vec<_> = items
            .iter()
            .filter(|v| {
                self.store
                    .borrow()
                    .database_contexts
                    .contains_key(&v.context)
            })
            .map(|v| v.file.id.as_str())
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let mut params = Object::new();
        params.insert("ids", json!(ids));
        const UNREFERENCED: &str =
            "LET $attached=array::flatten((SELECT VALUE inputs FROM agent_execution));
            LET $knowledge=array::flatten((SELECT VALUE artifacts FROM memory_version));
            SELECT VALUE file_id FROM agent_artifact_version WHERE file_id IN $ids AND !pinned
                AND id NOT IN $attached AND id NOT IN $knowledge
                AND (task=NONE OR !record::exists(task) OR task.finished_at!=NONE)";
        let free: Vec<String> = queries::select(db, UNREFERENCED, params).await?;
        let free: BTreeSet<_> = free.into_iter().collect();
        let store = self.store.borrow();
        items.retain(|v| {
            !store.database_contexts.contains_key(&v.context) || free.contains(&v.file.id)
        });
        Ok(())
    }

    pub(in crate::registry) async fn prune_tasks(&self) {
        let Some(db) = self.system_database.as_deref() else {
            self.store.borrow_mut().clean_tasks(events::now());
            return;
        };
        let owners = self
            .store
            .borrow()
            .retention
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        if owners.is_empty() {
            return;
        }
        let mut params = Object::new();
        params.insert("owners", json!(owners));
        let rows: Vec<Member> = match queries::select(db, TASKS, params).await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!(code=%e.code,"Cannot select tasks for retention");
                return;
            }
        };
        if rows.iter().any(|t| {
            !valid_id(&t.tid)
                || t.revision.is_none()
                || t.parent.as_deref().is_some_and(|p| !valid_id(p))
        }) {
            tracing::warn!("Invalid task retention metadata");
            return;
        }
        let trees = self.store.borrow().obsolete_trees(events::now(), rows);
        let mut removed = BTreeSet::new();
        for tree in trees {
            let root = &tree[0];
            // The archive remains authoritative if checkpoint removal fails or the transaction aborts.
            if !self.store.borrow().clean_journal(&tree) {
                continue;
            }
            if root.revision.is_some() {
                let mut params = Object::new();
                params.insert("owner", root.owner.clone());
                params.insert("tree", json!(tree));
                const CONFIRM: &str =
                    "RETURN $tree.all(|$v| !record::exists(type::record('agent_task',$v.tid)))";
                if let Err(e) = writes::commit_checked(
                    db,
                    include_str!("../../../asset/persistence/retention.surql"),
                    params.clone(),
                    CONFIRM,
                    params,
                )
                .await
                {
                    tracing::warn!(task_id=root.tid,code=%e.code,"Task cleanup deferred");
                    continue;
                }
            }
            removed.extend(tree.into_iter().map(|t| t.tid));
        }
        self.store.borrow_mut().remove_tasks(&removed);
    }
}
