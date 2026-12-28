use super::{Access, Object, Registry, SporeError};
use serde_json::Value;

#[derive(Clone)]
pub(crate) struct Area {
    pub scratch: Option<std::sync::Arc<super::Scratch>>,
    pub resource: String,
    pub kind: &'static str,
    pub subject: String,
    pub task: Option<(String, String)>,
    pub tool: Option<String>,
}

pub(crate) enum Selection<'a> {
    Find(Option<&'a str>),
    Relations(Option<&'a str>),
    Get(&'a str),
    Detail(&'a str),
    History(&'a str),
    Field(&'a str, i64, &'static str),
}

pub(crate) enum Change {
    Create(Value),
    Revise {
        id: String,
        version: i64,
        expected: i64,
        content: Option<Value>,
    },
}

impl Area {
    pub(super) fn params(&self) -> Object {
        let mut params = Object::new();
        params.insert("resource", self.resource.clone());
        params.insert("kind", self.kind.to_owned());
        params.insert("subject", self.subject.clone());
        params
    }
}

impl Registry {
    pub async fn names(
        &self,
        resource: &str,
        name: Option<&str>,
    ) -> Result<Vec<String>, SporeError> {
        let mut params = Object::new();
        params.insert("resource", resource.to_owned());
        if let Some(name) = name {
            params.insert("name", name.to_owned());
        }
        self.read(
            "SELECT VALUE subject FROM memory_scope
             WHERE memory = type::record('memory', $resource) AND memory.state = 'active'
             AND kind = 'named' AND ($name = NONE OR subject = $name) ORDER BY subject",
            params,
        )
        .await
    }

    pub async fn create_named(&self, area: &Area) -> Result<(), SporeError> {
        self.write("BEGIN TRANSACTION;
            LET $root = type::record('memory', $resource);
            LET $row = SELECT state FROM ONLY $root FOR UPDATE;
            IF $row.state != 'active' { THROW 'Inactive memory' };
            CREATE type::record('memory_scope', [$root, 'named', $subject])
                SET memory = $root, kind = 'named', subject = $subject, created_at = time::now() RETURN NONE;
            COMMIT TRANSACTION;",area.params()).await?;
        Ok(())
    }

    pub async fn publish(
        &self,
        area: &Area,
        policy: &Access,
        revision: Option<u64>,
        change: Change,
    ) -> Result<(String, i64), SporeError> {
        let mut params = area.params();
        let (id, expected) = match change {
            Change::Create(data) => {
                if let Some(event) = data["messageId"]
                    .as_str()
                    .and_then(|id| id.strip_prefix('m'))
                {
                    params.insert("event", event.to_owned());
                }
                params.insert("data", data);
                (uuid::Uuid::new_v4().to_string(), 0)
            }
            Change::Revise {
                id,
                version,
                expected,
                content,
            } => {
                if let Some(value) = content {
                    if version != expected {
                        return Err(conflict());
                    }
                    params.insert("replace_content", true);
                    params.insert("replacement", value);
                }
                params.insert("base", version);
                (id, expected)
            }
        };
        params.insert("local", id.clone());
        params.insert("expected", expected);
        let _guard = self.writer(&area.resource).await;
        let result = self
            .transaction(
                area,
                policy,
                revision,
                &["write"],
                concat!(include_str!("begin.surql"), include_str!("append.surql")),
                params,
            )
            .await?;
        if result == "missing" {
            return Err(missing());
        }
        for code in [
            "MEMORY_ENTRY_LIMIT",
            "MEMORY_ENTRY_TOO_LARGE",
            "MEMORY_STORAGE_LIMIT",
        ] {
            if result == code {
                return Err(SporeError::new(
                    "SporeError",
                    code,
                    "memory",
                    "Memory quota exceeded",
                ));
            }
        }
        match result.as_bool() {
            Some(true) => Ok((id, expected + 1)),
            Some(false) => Err(conflict()),
            _ => Err(super::failure("DATABASE_OUTCOME_UNKNOWN")),
        }
    }

    pub async fn pin_or_delete(
        &self,
        area: &Area,
        policy: &Access,
        revision: Option<u64>,
        id: &str,
        version: i64,
        pin: Option<bool>,
    ) -> Result<(), SporeError> {
        let mut params = area.params();
        if let Some(value) = pin {
            params.insert("pin", value);
        }
        params.insert("local", id.to_owned());
        params.insert("expected", version);
        let _guard = self.writer(&area.resource).await;
        let result = self
            .transaction(
                area,
                policy,
                revision,
                if pin.is_some() {
                    &["read", "write"]
                } else {
                    &["read", "write", "delete"]
                },
                concat!(include_str!("begin.surql"), include_str!("delete.surql")),
                params,
            )
            .await?;
        match result.as_str() {
            Some("ok") => Ok(()),
            Some("conflict") => Err(conflict()),
            Some("missing") => Err(missing()),
            Some("pinned") => Err(SporeError::new(
                "SporeError",
                "MEMORY_ENTRY_PINNED",
                "memory",
                "Cannot delete a pinned entry",
            )),
            _ => Err(super::failure("DATABASE_OUTCOME_UNKNOWN")),
        }
    }

    pub(super) async fn transaction(
        &self,
        area: &Area,
        policy: &Access,
        revision: Option<u64>,
        actions: &[&str],
        sql: &str,
        mut params: Object,
    ) -> Result<Value, SporeError> {
        if let Some((owner, task)) = &area.task {
            params.insert("owner", owner.clone());
            params.insert("tid", task.clone());
            params.insert(
                "revision",
                revision.ok_or_else(crate::access::denied)? as i64,
            );
        }
        // Recheck the grant after waiting for another writer on this resource.
        if let Some(tool) = &area.tool
            && (!policy.enforce("tool", tool, "view")
                || !policy.enforce("tool", tool, "call")
                || !policy.enforce("memory", &area.resource, "read"))
        {
            return Err(crate::access::denied());
        }
        if !actions
            .iter()
            .all(|action| policy.enforce("memory", &area.resource, action))
        {
            return Err(crate::access::denied());
        }
        // COMMIT can add a trailing NONE after the transaction's RETURN.
        self.write(sql, params)
            .await?
            .into_iter()
            .rev()
            .find(|v| !matches!(v, database::Value::None))
            .map(|v| v.into_json_value())
            .ok_or_else(|| super::failure("DATABASE_OUTCOME_UNKNOWN"))
    }

    pub async fn current(
        &self,
        area: &Area,
        selected: &[(String, i64)],
    ) -> Result<std::collections::HashSet<(String, i64)>, SporeError> {
        #[derive(serde::Deserialize)]
        struct Head {
            id: String,
            version: i64,
        }

        let mut params = area.params();
        params.insert(
            "ids",
            serde_json::json!(selected.iter().map(|(id, _)| id).collect::<Vec<_>>()),
        );
        let rows: Vec<Head> = self.read(include_str!("entries.surql"), params).await?;
        Ok(rows.into_iter().map(|row| (row.id, row.version)).collect())
    }

    pub async fn entries(
        &self,
        area: &Area,
        selection: Selection<'_>,
    ) -> Result<Vec<Value>, SporeError> {
        let mut params = area.params();
        match selection {
            Selection::Relations(id) => {
                params.insert("relations", true);
                if let Some(id) = id {
                    params.insert("edge", id.to_owned());
                }
            }
            Selection::Find(key) => {
                if let Some(key) = key {
                    params.insert("key", key.to_owned());
                }
            }
            Selection::Detail(id) => {
                params.insert("detail", true);
                params.insert("local", id.to_owned());
            }
            Selection::Get(id) => {
                params.insert("local", id.to_owned());
            }
            Selection::History(id) => {
                params.insert("local", id.to_owned());
                params.insert("history", true);
            }
            Selection::Field(id, version, field) => {
                params.insert("local", id.to_owned());
                params.insert("version", version);
                params.insert("field", field.to_owned());
            }
        };
        self.read(include_str!("entries.surql"), params).await
    }
}

pub(super) fn missing() -> SporeError {
    SporeError::new(
        "SporeError",
        "MEMORY_ENTRY_NOT_FOUND",
        "memory",
        "Unknown memory entry",
    )
}

pub(super) fn conflict() -> SporeError {
    SporeError::new(
        "SporeError",
        "MEMORY_VERSION_CONFLICT",
        "memory",
        "Memory entry has changed. Read the current version before retrying.",
    )
}
