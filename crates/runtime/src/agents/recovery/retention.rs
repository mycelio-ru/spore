use super::{Intent, Record, State, Storage, Store};
use anyhow::{Context, Result};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub(crate) struct TaskRetention {
    pub max_count: Option<usize>,
    pub ttl_ms: Option<u64>,
}

#[derive(Clone)]
pub(in crate::agents) struct Cleanup {
    pub(in crate::agents) policy: TaskRetention,
    // Disposal drops the live agent's journal, but its history still ages.
    location: Option<Storage>,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub(in crate::agents) struct Member {
    pub tid: String,
    #[serde(skip_serializing)]
    pub owner: String,
    pub parent: Option<String>,
    #[serde(skip_serializing)]
    pub created: u64,
    pub finished: Option<u64>,
    #[serde(skip_serializing)]
    pub source: Option<String>,
    pub revision: Option<u64>,
}

impl Store {
    pub(in crate::agents) fn track_tasks(&mut self, owner: &str, policy: TaskRetention) {
        if policy != TaskRetention::default() {
            let location = self.journals.get(owner).map(|j| j.storage.clone());
            self.retention
                .insert(owner.into(), Cleanup { policy, location });
        }
    }

    pub(in crate::agents) fn clean_tasks(&mut self, at: u64) {
        let mut removed = BTreeSet::new();
        for tree in self.obsolete_trees(at, Vec::new()) {
            if self.clean_journal(&tree) {
                removed.extend(tree.into_iter().map(|t| t.tid));
            }
        }
        self.remove_tasks(&removed);
    }

    pub(in crate::agents) fn obsolete_trees(
        &self,
        at: u64,
        mut tasks: Vec<Member>,
    ) -> Vec<Vec<Member>> {
        if self.retention.is_empty() {
            return vec![];
        }
        // Durable rows also cover terminal descendants that were never restored into the live registry.
        for record in self.records.values() {
            let Record::Task(task) = record else { continue };
            let t = &task.task;
            if task.database_registration.get() || !self.retention.contains_key(&t.owner_id) {
                continue;
            }
            tasks.push(Member {
                tid: t.id.clone(),
                owner: t.owner_id.clone(),
                parent: t.parent_id.clone(),
                created: t.created_at,
                finished: task.finished_at(),
                source: None,
                revision: None,
            });
        }
        let mut children = BTreeMap::<String, Vec<Member>>::new();
        let mut roots = Vec::new();
        for task in tasks {
            if let Some(parent) = &task.parent {
                children.entry(parent.clone()).or_default().push(task);
            } else {
                roots.push(task);
            }
        }
        let mut trees = Vec::new();
        for root in roots {
            let Some(rule) = self
                .retention
                .get(&root.owner)
                .or_else(|| self.retention.get(root.source.as_ref()?))
            else {
                continue;
            };
            let mut tree = vec![root];
            let mut i = 0;
            let mut finished = 0;
            while i < tree.len() {
                let t = &tree[i];
                let Some(at) = t.finished else { break };
                if t.owner != tree[0].owner
                    || t.revision.is_some() != tree[0].revision.is_some()
                    || self.registering.contains_key(&t.tid)
                    || self.registering_children(&t.tid).next().is_some()
                    || matches!(self.records.get(&t.tid), Some(Record::Task(live)) if live.outcome().is_none())
                {
                    break;
                }
                finished = finished.max(at);
                if let Some(branch) = children.remove(&t.tid) {
                    tree.extend(branch)
                }
                i += 1;
            }
            if i == tree.len() {
                trees.push((finished, rule.policy, tree));
            }
        }
        trees.sort_unstable_by(|(a, _, x), (b, _, y)| {
            Reverse((a, x[0].created, &x[0].tid)).cmp(&Reverse((b, y[0].created, &y[0].tid)))
        });
        let mut counts = BTreeMap::new();
        let mut obsolete = Vec::new();
        for (finished, policy, tree) in trees {
            let count = counts.entry(tree[0].owner.clone()).or_insert(0usize);
            if policy
                .ttl_ms
                .is_some_and(|ttl| at.saturating_sub(finished) >= ttl)
                || policy.max_count.is_some_and(|n| *count >= n)
            {
                obsolete.push(tree);
            } else {
                *count += tree.len();
            }
        }
        obsolete
    }

    pub(in crate::agents) fn clean_journal(&self, tree: &[Member]) -> bool {
        let root = &tree[0];
        let Some(storage) = self
            .retention
            .get(&root.owner)
            .and_then(|rule| rule.location.as_ref())
        else {
            return true;
        };
        let messages = self
            .incoming
            .iter()
            .filter(|(_, (tid, _))| *tid == root.tid)
            .map(|((_, _, mid), _)| mid.clone())
            .collect();
        if let Err(error) = self.remove_checkpoints(storage, tree, messages) {
            tracing::warn!(task_id=root.tid,%error,"Task cleanup failed");
            return false;
        }
        true
    }

    fn remove_checkpoints(
        &self,
        storage: &Storage,
        tree: &[Member],
        messages: Vec<String>,
    ) -> Result<()> {
        // Child checkpoints include their ancestors. Delete leaves first so a crash
        // cannot reconstruct a removed parent from a surviving child.
        for task in tree.iter().rev() {
            let path = storage.path(&task.tid);
            if task.parent.is_none() && !messages.is_empty() {
                let Some(Record::Task(record)) = self.records.get(&task.tid) else {
                    anyhow::bail!("missing A2A root")
                };
                let t = &record.task;
                // A retry must still find its original ID and report Task not found.
                let marker = Intent {
                    format: 1,
                    owner: t.owner_id.clone(),
                    subject: self
                        .stable_subject(&t.initiator)
                        .context("unstable A2A initiator")?
                        .into(),
                    forks: Default::default(),
                    call: serde_json::Value::Null,
                    lineage: Vec::new(),
                    recovered_at: None,
                    state: State::Retired {
                        id: t.id.clone(),
                        messages,
                    },
                };
                storage.write(&path, serde_json::to_vec(&marker)?)?;
                return Ok(());
            }
            storage.remove(&path)?;
        }
        Ok(())
    }
}
