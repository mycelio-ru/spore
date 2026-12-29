use crate::errors::{Error, Result};
use ::agent::databases::parse_endpoint;
use ::database::ReadRetry;
use runtime::metrics::{Binding, Entity, MetricCatalog};
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::Path;
use toml::{Table, Value};

pub use ::agent::databases::{DatabaseAuth, DatabaseConfig, DatabaseMode};

pub(super) fn resolve(
    declarations: Option<Value>,
    config_dir: &Path,
    metrics: &mut MetricCatalog,
) -> Result<BTreeMap<String, DatabaseConfig>> {
    let mut databases = BTreeMap::new();
    let Some(declarations) = declarations else {
        return Ok(databases);
    };
    let Value::Array(entries) = declarations else {
        return Err(Error::Databases);
    };
    for entry in entries {
        let Value::Table(mut fields) = entry else {
            return Err(Error::DatabaseTable);
        };
        let id = take_string(&mut fields, "id")?.ok_or(Error::DatabaseId)?;
        if databases.contains_key(&id) {
            return Err(Error::DuplicateDatabase(format!(
                "duplicate database '{id}'"
            )));
        }
        let bindings: Vec<Binding> = match fields.remove("metrics") {
            Some(value) => value.try_into().map_err(|_| {
                Error::DatabaseMetrics(format!("database '{id}'.metrics: expected [[database.metrics]] with registry and collect options"))
            })?,
            None => Vec::new(),
        };
        metrics.bind(Entity::Database, &id, bindings)?;
        let config = settings(fields, config_dir)
            .map_err(|error| Error::DatabaseConfig(format!("database '{id}': {error}")))?;
        databases.insert(id, config);
    }
    Ok(databases)
}

// Report field names only. TOML values may contain credentials, even in invalid declarations.
fn take_string(fields: &mut Table, key: &str) -> Result<Option<String>> {
    match fields.remove(key) {
        None => Ok(None),
        Some(Value::String(value)) if !value.trim().is_empty() => Ok(Some(value)),
        Some(_) => Err(Error::Credential(format!(
            "{key} must be a nonempty string"
        ))),
    }
}

pub(super) fn system(value: Value) -> Result<DatabaseConfig> {
    let Value::Table(mut fields) = value else {
        return Err(Error::SystemDatabase);
    };
    let backend = external(&mut fields)?;
    finish(fields, backend, "main")
}

fn external(fields: &mut Table) -> Result<DatabaseMode> {
    let raw = take_string(fields, "endpoint")?.ok_or(Error::Endpoint)?;
    Ok(DatabaseMode::External {
        endpoint: parse_endpoint(&raw)?,
        auth: auth(fields)?,
    })
}

fn settings(mut fields: Table, config_dir: &Path) -> Result<DatabaseConfig> {
    let mode = take_string(&mut fields, "mode")?.ok_or(Error::Mode)?;
    let backend = match mode.as_str() {
        "external" => external(&mut fields)?,
        "embedded" => {
            let path =
                take_string(&mut fields, "path")?.unwrap_or_else(|| "./data/database".into());
            DatabaseMode::Embedded {
                path: config_dir.join(path),
            }
        }
        _ => return Err(Error::UnknownMode),
    };
    finish(fields, backend, "spore")
}

fn finish(mut fields: Table, mode: DatabaseMode, default_db: &str) -> Result<DatabaseConfig> {
    let namespace = take_string(&mut fields, "namespace")?.unwrap_or_else(|| "spore".into());
    let database = take_string(&mut fields, "database")?.unwrap_or_else(|| default_db.into());
    let retry = retry(fields.remove("retry"))?;
    if let Some(key) = fields.keys().next() {
        let kind = match mode {
            DatabaseMode::External { .. } => "external",
            DatabaseMode::Embedded { .. } => "embedded",
        };
        return Err(Error::DatabaseField(format!(
            "field '{key}' is not supported in {kind} mode"
        )));
    }
    Ok(DatabaseConfig {
        namespace,
        database,
        mode,
        retry,
    })
}

fn retry(value: Option<Value>) -> Result<ReadRetry> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Settings {
        enabled: Option<bool>,
        max_attempts: Option<NonZeroU32>,
        initial_delay: Option<String>,
        max_delay: Option<String>,
        multiplier: Option<f64>,
        jitter: Option<bool>,
    }

    let defaults = ReadRetry::default();
    let Some(value) = value else {
        return Ok(defaults);
    };
    if !value.is_table() {
        return Err(Error::Retry);
    }
    let settings: Settings = value.try_into().map_err(|_| Error::RetrySettings)?;
    let delay = |value: Option<String>, default, field| match value {
        None => Ok(default),
        Some(text) => runtime::module::positive_duration(&text)
            .and_then(|d| u32::try_from(d.as_millis()).ok())
            .ok_or_else(|| {
                Error::Delay({
                    format!("retry.{field} must be a positive duration such as 50ms or 1s")
                })
            }),
    };
    let initial_delay_ms = delay(
        settings.initial_delay,
        defaults.initial_delay_ms,
        "initial_delay",
    )?;
    let max_delay_ms = delay(settings.max_delay, defaults.max_delay_ms, "max_delay")?;
    if initial_delay_ms > max_delay_ms {
        return Err(Error::DelayRange);
    }
    let multiplier = settings
        .multiplier
        .unwrap_or(f64::from(defaults.multiplier.get()));
    let multiplier = NonZeroU32::new(multiplier as u32)
        .filter(|n| f64::from(n.get()) == multiplier)
        .ok_or(Error::Multiplier)?;
    Ok(ReadRetry {
        max_attempts: if settings.enabled == Some(false) {
            NonZeroU32::MIN
        } else {
            settings.max_attempts.unwrap_or(defaults.max_attempts)
        },
        initial_delay_ms,
        max_delay_ms,
        multiplier,
        jitter: settings.jitter.unwrap_or(defaults.jitter),
    })
}

fn auth(fields: &mut Table) -> Result<Option<DatabaseAuth>> {
    let username = take_string(fields, "username")?;
    let password = take_string(fields, "password")?;
    match (username, password) {
        (None, None) => Ok(None),
        (Some(username), Some(password)) => Ok(Some(DatabaseAuth { username, password })),
        _ => Err(Error::Auth),
    }
}
