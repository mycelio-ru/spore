use super::{Area, MemoryError, Registry};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, Copy)]
pub struct Search<'a> {
    pub query: &'a str,
    pub key: Option<&'a str>,
    pub fulltext: bool,
    pub threshold: f64,
}

#[derive(serde::Deserialize)]
pub struct Hit {
    pub id: String,
    pub version: i64,
    pub(super) score: f64,
}

impl Registry {
    pub async fn lexical(&self, area: &Area, search: &Search<'_>) -> Result<Vec<Hit>, MemoryError> {
        let mut params = area.params();
        params.insert("query", search.query.to_owned());
        params.insert("fulltext", search.fulltext);
        params.insert("threshold", search.threshold);
        if let Some(key) = search.key {
            params.insert("key", key.to_owned());
        }
        self.read(include_str!("../../asset/memory/entries.surql"), params)
            .await
    }
}

pub struct Embedding {
    pub id: String,
    stamp: String,
    model: Arc<inference::llm::Model>,
    client: Arc<http::NamedClient>,
}

#[derive(serde::Deserialize)]
struct Input {
    id: String,
    version: i64,
    body: Option<String>,
    size: Option<usize>,
}

impl Embedding {
    pub fn new(
        id: &str,
        model: Arc<inference::llm::Model>,
        client: Arc<http::NamedClient>,
    ) -> Self {
        let identity = json!(["content-v1", model.name, model.endpoint.as_str()]);
        Self {
            id: id.into(),
            stamp: format!("{id}:{:x}", Sha256::digest(identity.to_string())),
            model,
            client,
        }
    }

    fn error(&self, code: &'static str) -> MemoryError {
        if code == "ACCESS_DENIED" {
            return MemoryError::Denied;
        }
        MemoryError::Model {
            id: self.id.clone(),
            code,
        }
    }

    pub async fn search(
        &self,
        db: &Registry,
        area: &Area,
        search: Search<'_>,
        allowed: impl Fn() -> bool,
    ) -> Result<Vec<Hit>, MemoryError> {
        let mut params = area.params();
        params.insert("stamp", self.stamp.clone());
        if let Some(key) = search.key {
            params.insert("key", key.to_owned());
        }
        let mut rows: Vec<Input> = db
            .read(
                include_str!("../../asset/memory/entries.surql"),
                params.clone(),
            )
            .await?;
        rows.retain(|row| {
            row.size.is_some() || row.body.as_ref().is_some_and(|s| !s.trim().is_empty())
        });
        if rows.is_empty() {
            return Ok(vec![]);
        }
        let dimension = rows.iter().find_map(|r| r.size);
        if rows.iter().any(|r| r.size.is_some() && r.size != dimension) {
            return Err(self.error("MODEL_EMBEDDING_DIMENSION_MISMATCH"));
        }
        let error = |e| match e {
            inference::llm::ChatError::Failure(code) => self.error(code),
            inference::llm::ChatError::Input(_) => self.error("MODEL_INVALID_INPUT"),
        };
        let mut vectors = self
            .model
            .embed(&self.client, &[search.query], dimension, &allowed)
            .await
            .map_err(error)?;
        let vector = vectors
            .pop()
            .ok_or_else(|| self.error("MODEL_INVALID_RESPONSE"))?;
        rows.retain(|r| r.size.is_none());
        for batch in rows.chunks(32) {
            let texts = batch
                .iter()
                .map(|r| r.body.as_deref().unwrap_or_default())
                .collect::<Vec<_>>();
            let vectors = self
                .model
                .embed(&self.client, &texts, Some(vector.len()), &allowed)
                .await
                .map_err(error)?;
            let items = batch
                .iter()
                .zip(vectors)
                .map(|(r, v)| json!({"id":r.id, "version":r.version, "vector":v}))
                .collect();
            let mut write = params.clone();
            write.insert("items", Value::Array(items));
            let _guard = db.writer(&area.resource).await;
            if !allowed() {
                return Err(MemoryError::Denied);
            }
            db.write(include_str!("../../asset/memory/embed.surql"), write)
                .await?;
        }
        params.insert("vector", json!(vector));
        let mut scores: Vec<Hit> = db
            .read(include_str!("../../asset/memory/entries.surql"), params)
            .await?;
        for hit in &mut scores {
            hit.score = (hit.score.clamp(-1., 1.) + 1.) / 2.;
        }
        if search.fulltext {
            let lexical = db
                .lexical(
                    area,
                    &Search {
                        threshold: 0.,
                        ..search
                    },
                )
                .await?;
            let weights: HashMap<_, _> = lexical
                .iter()
                .map(|h| ((h.id.as_str(), h.version), h.score))
                .collect();
            for hit in &mut scores {
                let weight = weights
                    .get(&(hit.id.as_str(), hit.version))
                    .copied()
                    .unwrap_or_default();
                hit.score = (hit.score + weight) / 2.;
            }
        }
        scores.retain(|hit| hit.score >= search.threshold);
        // Keep the database order (createdAt, id) for ties.
        scores.sort_by(|a, b| b.score.total_cmp(&a.score));
        Ok(scores)
    }
}
