use super::{Access, Area, Registry, SporeError, embedding::Hit};

pub(crate) enum RelationChange {
    Create {
        from: String,
        to: String,
        kind: String,
    },
    Delete(String),
}

pub(crate) struct Neighbors {
    pub origin: String,
    pub relation: Option<String>,
    pub direction: String,
}

impl Registry {
    pub async fn neighbors(
        &self,
        area: &Area,
        request: &Neighbors,
        key: Option<&str>,
    ) -> Result<Vec<Hit>, SporeError> {
        let mut params = area.params();
        params.insert("related", request.origin.clone());
        params.insert("direction", request.direction.clone());
        if let Some(label) = &request.relation {
            params.insert("label", label.clone());
        }
        if let Some(key) = key {
            params.insert("key", key.to_owned());
        }
        self.read(include_str!("entries.surql"), params).await
    }

    pub async fn relate(
        &self,
        area: &Area,
        policy: &Access,
        revision: Option<u64>,
        change: RelationChange,
    ) -> Result<Option<String>, SporeError> {
        let mut params = area.params();
        let (id, remove) = match change {
            RelationChange::Create { from, to, kind } => {
                params.insert("start", from);
                params.insert("end", to);
                params.insert("label", kind);
                (uuid::Uuid::new_v4().to_string(), false)
            }
            RelationChange::Delete(id) => (id, true),
        };
        params.insert("remove", remove);
        params.insert("edge", id.clone());
        let _guard = self.writer(&area.resource).await;
        let reply = self
            .transaction(
                area,
                policy,
                revision,
                if remove {
                    &["read", "write", "delete"]
                } else {
                    &["read", "write"]
                },
                concat!(include_str!("begin.surql"), include_str!("relate.surql")),
                params,
            )
            .await?;
        match reply.as_str() {
            Some("ok") => Ok((!remove).then_some(id)),
            Some("missing") => Err(SporeError::new(
                "SporeError",
                "MEMORY_RELATION_NOT_FOUND",
                "memory",
                "Unknown memory relation or endpoint",
            )),
            Some("cycle") => Err(SporeError::new(
                "SporeError",
                "MEMORY_RELATION_CYCLE",
                "memory",
                "A supersedes relation cannot form a cycle",
            )),
            _ => Err(super::failure("DATABASE_OUTCOME_UNKNOWN")),
        }
    }
}
