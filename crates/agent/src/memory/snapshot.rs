use super::{Access, Area, MemoryError, Registry};

impl Registry {
    pub async fn snapshot(
        &self,
        area: &Area,
        policy: &Access,
        revision: Option<u64>,
    ) -> Result<String, MemoryError> {
        let _copies = self.snapshots.read().await;
        let id = uuid::Uuid::new_v4().to_string();
        let mut params = area.params();
        params.insert("destination", id.clone());
        // The transaction reads a consistent snapshot without holding the original's writer.
        let reply = self
            .transaction(
                area,
                policy,
                revision,
                &["read", "clone"],
                concat!(
                    include_str!("../../asset/memory/begin.surql"),
                    include_str!("../../asset/memory/snapshot.surql")
                ),
                params,
            )
            .await?;
        if reply.as_str() != Some(&id) {
            return Err(MemoryError::OutcomeUnknown);
        }
        Ok(id)
    }
}
