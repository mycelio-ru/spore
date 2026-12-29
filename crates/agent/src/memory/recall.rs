use super::{Area, MemoryError, Registry, View};
use serde_json::Value;

#[derive(Clone, serde::Serialize)]
pub struct Pick {
    pub id: String,
    pub version: i64,
    pub score: usize,
}

#[derive(serde::Deserialize)]
pub struct Note {
    pub id: String,
    pub version: i64,
    pub key: Option<String>,
    #[serde(default)]
    pub content: Value,
    pub pinned: bool,
    pub importance: f64,
    pub updated: i64,
    pub score: usize,
}

impl Registry {
    pub async fn recall(
        &self,
        id: &str,
        view: &View,
        query: Option<&str>,
        picked: Option<&[Pick]>,
    ) -> Result<Vec<Note>, MemoryError> {
        let mut params = Area {
            resource: id.to_owned(),
            kind: view.kind(),
            subject: view.subject.clone(),
            task: None,
            scratch: None,
            tool: None,
        }
        .params();
        if let Some(picked) = picked {
            if picked.is_empty() {
                return Ok(Vec::new());
            }
            params.insert("picked", serde_json::json!(picked));
        } else if let Some(query) = query {
            params.insert("query", query.to_owned());
        }
        let mut notes: Vec<Note> = self
            .read(include_str!("../../asset/memory/recall.surql"), params)
            .await?;
        if let Some(picked) = picked {
            let scores: std::collections::BTreeMap<_, _> = picked
                .iter()
                .map(|p| ((&p.id, p.version), p.score))
                .collect();
            notes.retain_mut(|note| {
                let Some(score) = scores.get(&(&note.id, note.version)) else {
                    return false;
                };
                note.score = *score;
                true
            });
        }
        Ok(notes)
    }
}
