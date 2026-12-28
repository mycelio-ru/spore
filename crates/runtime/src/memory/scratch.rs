use super::{
    Change, Neighbors, RelationChange, Search, Selection, SporeError,
    embedding::Hit,
    entries::{conflict, missing},
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

// This travels with live registrations only, never with a serializable task request.
#[derive(Clone)]
pub(crate) enum Attachment {
    Local(Arc<Scratch>),
    Snapshot(String),
}

impl Attachment {
    pub fn id(&self) -> &str {
        match self {
            Self::Local(notes) => &notes.id,
            Self::Snapshot(id) => id,
        }
    }
}

pub(crate) struct Scratch {
    pub id: String,
    limit: usize,
    data: Mutex<Data>,
}

#[derive(Default, Clone)]
struct Data {
    entries: Vec<Vec<Value>>,
    edges: Vec<Value>,
}

fn error(code: &'static str) -> SporeError {
    SporeError::new("SporeError", code, "memory", code)
}

fn now() -> u64 {
    crate::executor::hooks::now() as u64
}

impl Scratch {
    pub fn new(id: String, limit: usize) -> Arc<Self> {
        Arc::new(Self {
            id,
            limit,
            data: Mutex::default(),
        })
    }

    pub fn snapshot(&self) -> Arc<Self> {
        Arc::new(Self {
            id: Uuid::new_v4().to_string(),
            limit: self.limit,
            data: Mutex::new(self.data.lock().unwrap().clone()),
        })
    }

    pub fn publish(&self, change: Change) -> Result<(String, i64), SporeError> {
        let mut data = self.data.lock().unwrap();
        match change {
            Change::Create(mut row) => {
                if row.get("messageId").is_some() || row.get("artifacts").is_some() {
                    return Err(error("MEMORY_LOCAL_LINK_UNSUPPORTED"));
                }
                if data.entries.len() >= self.limit {
                    return Err(error("MEMORY_ENTRY_LIMIT"));
                }
                let id = Uuid::new_v4().to_string();
                let time = now();
                row["id"] = json!(id);
                row["version"] = json!(1);
                row["pinned"] = json!(false);
                row["createdAt"] = json!(time);
                row["updatedAt"] = json!(time);
                let fields = row.as_object_mut().unwrap();
                fields.remove("memory");
                fields.entry("kind").or_insert(json!("semantic"));
                fields.entry("importance").or_insert(json!(1));
                fields.entry("tags").or_insert(json!([]));
                fields.entry("metadata").or_insert(json!({}));
                fields.insert("artifacts".into(), json!([]));
                data.entries.push(vec![row]);
                Ok((id, 1))
            }
            Change::Revise {
                id,
                version,
                expected,
                content,
            } => {
                let versions = data
                    .entries
                    .iter_mut()
                    .find(|v| v[0]["id"] == id)
                    .ok_or_else(missing)?;
                if versions.len() as i64 != expected || (content.is_some() && version != expected) {
                    return Err(conflict());
                }
                let mut row = versions
                    .get((version - 1) as usize)
                    .ok_or_else(missing)?
                    .clone();
                if let Some(value) = content {
                    row["content"] = value;
                }
                row["version"] = json!(expected + 1);
                row["updatedAt"] = json!(now());
                versions.push(row);
                Ok((id, expected + 1))
            }
        }
    }

    pub fn pin_or_delete(
        &self,
        id: &str,
        version: i64,
        pin: Option<bool>,
    ) -> Result<(), SporeError> {
        let mut data = self.data.lock().unwrap();
        let pos = data
            .entries
            .iter()
            .position(|v| v[0]["id"] == id)
            .ok_or_else(missing)?;
        if data.entries[pos].len() as i64 != version {
            return Err(conflict());
        }
        if let Some(value) = pin {
            data.entries[pos][0]["pinned"] = json!(value);
            return Ok(());
        }
        if data.entries[pos][0]["pinned"] == true {
            return Err(error("MEMORY_ENTRY_PINNED"));
        }
        data.entries.remove(pos);
        data.edges.retain(|e| e["from"] != id && e["to"] != id);
        Ok(())
    }

    pub fn entries(&self, selection: Selection<'_>) -> Vec<Value> {
        let data = self.data.lock().unwrap();
        if let Selection::Relations(id) = selection {
            return data
                .edges
                .iter()
                .filter(|e| id.is_none_or(|id| e["id"] == id))
                .cloned()
                .collect();
        }
        let mut rows = Vec::new();
        for versions in &data.entries {
            let row = versions.last().unwrap();
            let id = &row["id"];
            let version = versions.len();
            match selection {
                Selection::Find(key) if key.is_none_or(|k| row["key"] == k) => {
                    let mut item = json!({"id":id,"version":version,"createdAt":row["createdAt"]});
                    if let Some(key) = row.get("key") {
                        item["key"] = key.clone();
                    }
                    rows.push(item);
                }
                Selection::Get(key) if id == key => rows.push(json!({"version":version})),
                Selection::Detail(key) if id == key => {
                    let mut item = row.clone();
                    item.as_object_mut().unwrap().retain(|k, _| {
                        matches!(
                            k.as_str(),
                            "id" | "version" | "key" | "kind" | "tags" | "content" | "expiresAt"
                        )
                    });
                    rows.push(item);
                }
                Selection::History(key) if id == key => {
                    rows.extend((1..=version).map(|v| json!({"version":v,"head":version})))
                }
                Selection::Field(key, n, field) if id == key => {
                    if let Some(v) = versions.get((n - 1) as usize) {
                        let value = if field == "pinned" {
                            &versions[0][field]
                        } else {
                            &v[field]
                        };
                        rows.push(json!({(field):value}));
                    }
                }
                _ => {}
            }
        }
        rows
    }

    pub fn relate(&self, change: RelationChange) -> Result<Option<String>, SporeError> {
        let mut data = self.data.lock().unwrap();
        let absent = || error("MEMORY_RELATION_NOT_FOUND");
        match change {
            RelationChange::Delete(id) => {
                let pos = data
                    .edges
                    .iter()
                    .position(|e| e["id"] == id)
                    .ok_or_else(absent)?;
                data.edges.remove(pos);
                Ok(None)
            }
            RelationChange::Create { from, to, kind } => {
                if [&from, &to]
                    .iter()
                    .any(|id| !data.entries.iter().any(|v| v[0]["id"] == id.as_str()))
                {
                    return Err(absent());
                }
                if kind == "supersedes" {
                    let mut pending = vec![to.as_str()];
                    let mut visited = std::collections::HashSet::new();
                    while let Some(node) = pending.pop() {
                        if node == from {
                            return Err(error("MEMORY_RELATION_CYCLE"));
                        }
                        if visited.insert(node) {
                            pending.extend(
                                data.edges
                                    .iter()
                                    .filter(|e| e["type"] == "supersedes" && e["from"] == node)
                                    .filter_map(|e| e["to"].as_str()),
                            );
                        }
                    }
                }
                let id = Uuid::new_v4().to_string();
                data.edges
                    .push(json!({"id":id,"from":from,"to":to,"type":kind,"createdAt":now()}));
                Ok(Some(id))
            }
        }
    }

    pub fn search(&self, query: &Search<'_>, related: Option<&Neighbors>) -> Vec<Hit> {
        let data = self.data.lock().unwrap();
        let text = query.query.to_lowercase();
        let mut hits = Vec::new();
        for versions in &data.entries {
            let row = versions.last().unwrap();
            if query.key.is_some_and(|k| row["key"] != k) {
                continue;
            }
            let id = row["id"].as_str().unwrap();
            let score = if let Some(n) = related {
                if !data.edges.iter().any(|edge| {
                    n.relation.as_ref().is_none_or(|kind| edge["type"] == *kind)
                        && ((n.direction != "in" && edge["from"] == n.origin && edge["to"] == id)
                            || (n.direction != "out"
                                && edge["to"] == n.origin
                                && edge["from"] == id))
                }) {
                    continue;
                }
                1.0
            } else {
                let content = &row["content"];
                let body = content
                    .as_str()
                    .map(str::to_lowercase)
                    .unwrap_or_else(|| content.to_string().to_lowercase());
                if body == text {
                    1.0
                } else if body.starts_with(&text) {
                    0.75
                } else if body.contains(&text) {
                    0.5
                } else {
                    continue;
                }
            };
            if score >= query.threshold {
                hits.push(Hit {
                    id: id.into(),
                    version: versions.len() as i64,
                    score,
                });
            }
        }
        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        hits
    }
}
