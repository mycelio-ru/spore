use crate::Result;
use database::{Database, Object, Value, surrealdb::types::Number};
use sha2::{Digest, Sha256};

// The position is the numeric record key. Append only.
const MIGRATIONS: &[(&str, &str)] = &[
    (
        "migration",
        include_str!("../../asset/migrations/001_migration.surql"),
    ),
    (
        "agents",
        include_str!("../../asset/migrations/002_agents.surql"),
    ),
    (
        "execution",
        include_str!("../../asset/migrations/003_execution.surql"),
    ),
    (
        "artifacts",
        include_str!("../../asset/migrations/004_artifacts.surql"),
    ),
    (
        "memory",
        include_str!("../../asset/migrations/005_memory.surql"),
    ),
    (
        "task_write",
        include_str!("../../asset/migrations/006_task_write.surql"),
    ),
    (
        "dialogue",
        include_str!("../../asset/migrations/007_dialogue.surql"),
    ),
    (
        "execution_revision",
        include_str!("../../asset/migrations/008_execution_revision.surql"),
    ),
    (
        "artifact_pending",
        include_str!("../../asset/migrations/009_artifact_pending.surql"),
    ),
    (
        "memory_fulltext",
        include_str!("../../asset/migrations/010_memory_fulltext.surql"),
    ),
    (
        "memory_limits",
        include_str!("../../asset/migrations/011_memory_limits.surql"),
    ),
    (
        "memory_origin",
        include_str!("../../asset/migrations/012_memory_origin.surql"),
    ),
    (
        "memory_origin_index",
        include_str!("../../asset/migrations/013_memory_origin_index.surql"),
    ),
];

const HISTORY: &str = "IF (INFO FOR DB).tables.migration != NONE {
    SELECT record::id(id) AS version, name, checksum, applied_at FROM migration ORDER BY version
} ELSE { [] }";

fn checksum(sql: &str) -> String {
    format!("{:x}", Sha256::digest(sql.replace("\r\n", "\n")))
}

fn validate(rows: &[Value]) -> Result<()> {
    if rows.len() > MIGRATIONS.len() {
        return Err(crate::Error::SchemaNewer);
    }
    for (index, row) in rows.iter().enumerate() {
        let version = (index + 1) as i64;
        let (name, sql) = MIGRATIONS[index];
        let Value::Object(row) = row else {
            return Err(crate::Error::MigrationHistory);
        };
        if !(matches!(row.get("version"), Some(Value::Number(Number::Int(n))) if *n == version)
            && row.get("name") == Some(&Value::String(name.into()))
            && matches!(row.get("applied_at"), Some(Value::Datetime(_))))
        {
            return Err(crate::Error::MigrationVersion(format!(
                "invalid migration history at version {version}"
            )));
        };
        if !(row.get("checksum") == Some(&Value::String(checksum(sql)))) {
            return Err(crate::Error::MigrationChecksum(format!(
                "migration {version} ({name}) checksum mismatch"
            )));
        }
    }
    Ok(())
}

pub(super) async fn apply(db: &Database) -> Result<()> {
    // Startup is fail-fast. Never retry a transaction with an unconfirmed commit.
    let history = db
        .query(HISTORY, Object::new())
        .await
        .map_err(|_| crate::Error::MigrationRead)?;
    let [Value::Array(rows)] = history.as_slice() else {
        return Err(crate::Error::MigrationHistory);
    };
    validate(rows)?;
    for (index, &(name, sql)) in MIGRATIONS.iter().enumerate().skip(rows.len()) {
        let version = index + 1;
        let transaction = format!(
            "BEGIN TRANSACTION;\n{sql}\nCREATE migration:{version} SET name = $name, checksum = $checksum, applied_at = time::now();\nCOMMIT TRANSACTION;"
        );
        let mut params = Object::new();
        params.insert("name", name.to_owned());
        params.insert("checksum", checksum(sql));
        db.query(&transaction, params).await.map_err(|error| {
            let reason = match error {
                database::Error::OutcomeUnknown(_) => "commit not confirmed",
                _ => "failed",
            };
            crate::Error::Migration(format!("migration {version} ({name}) {reason}"))
        })?;
    }
    Ok(())
}

#[test]
fn history_must_be_a_prefix_of_the_embedded_migrations() {
    let mut history = Vec::new();
    validate(&history).unwrap();
    for (index, &(name, sql)) in MIGRATIONS.iter().enumerate() {
        let mut row = Object::new();
        row.insert("version", (index + 1) as i64);
        row.insert("name", name.to_owned());
        row.insert("checksum", checksum(&sql.replace('\n', "\r\n")));
        row.insert("applied_at", Value::Datetime(Default::default()));
        history.push(Value::Object(row));
        validate(&history).unwrap();
    }
    history.push(Value::None);
    assert!(
        validate(&history)
            .unwrap_err()
            .to_string()
            .contains("newer")
    );
    history.pop();
    history.swap(0, 1);
    assert!(validate(&history).is_err());
}
