use crate::metrics::{Binding, Entity, MetricCatalog};
use ::database::ReadRetry;
use anyhow::{Context, Result, anyhow, bail, ensure};
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use toml::{Table, Value};
use url::Url;

#[derive(Clone)]
pub struct DatabaseConfig {
    pub namespace: String,
    pub database: String,
    pub mode: DatabaseMode,
    pub retry: ReadRetry,
}

#[derive(Clone)]
pub enum DatabaseMode {
    External {
        endpoint: Url,
        auth: Option<DatabaseAuthEnv>,
    },
    Embedded {
        path: PathBuf,
    },
}

#[derive(Clone)]
pub struct DatabaseAuthEnv {
    pub username_env: String,
    pub password_env: String,
}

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
        bail!("database declarations must use [[database]]");
    };
    for entry in entries {
        let Value::Table(mut fields) = entry else {
            bail!("expected a [[database]] table");
        };
        let id = take_string(&mut fields, "id")?.context("missing database id")?;
        ensure!(!databases.contains_key(&id), "duplicate database '{id}'");
        let bindings: Vec<Binding> = match fields.remove("metrics") {
            Some(value) => value.try_into().map_err(|_| {
                anyhow!("database '{id}'.metrics: expected [[database.metrics]] with registry and collect options")
            })?,
            None => Vec::new(),
        };
        metrics.bind(Entity::Database, &id, bindings)?;
        let config =
            settings(fields, config_dir).map_err(|error| anyhow!("database '{id}': {error}"))?;
        databases.insert(id, config);
    }
    Ok(databases)
}

// Report field names only. TOML values may contain credentials, even in invalid declarations.
fn take_string(fields: &mut Table, key: &str) -> Result<Option<String>> {
    match fields.remove(key) {
        None => Ok(None),
        Some(Value::String(value)) if !value.trim().is_empty() => Ok(Some(value)),
        Some(_) => bail!("{key} must be a nonempty string"),
    }
}

pub(super) fn system(value: Value) -> Result<DatabaseConfig> {
    let Value::Table(mut fields) = value else {
        bail!("expected a [runtime.database] table");
    };
    let backend = external(&mut fields)?;
    finish(fields, backend, "main")
}

fn external(fields: &mut Table) -> Result<DatabaseMode> {
    let raw = take_string(fields, "endpoint")?.context("missing endpoint")?;
    Ok(DatabaseMode::External {
        endpoint: parse_endpoint(&raw)?,
        auth: auth_env(fields)?,
    })
}

fn settings(mut fields: Table, config_dir: &Path) -> Result<DatabaseConfig> {
    let mode = take_string(&mut fields, "mode")?.context("missing mode")?;
    let backend = match mode.as_str() {
        "external" => external(&mut fields)?,
        "embedded" => {
            let path =
                take_string(&mut fields, "path")?.unwrap_or_else(|| "./data/database".into());
            DatabaseMode::Embedded {
                path: config_dir.join(path),
            }
        }
        _ => bail!("unknown mode (expected external or embedded)"),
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
        bail!("field '{key}' is not supported in {kind} mode");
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
    ensure!(value.is_table(), "retry must be a table");
    let settings: Settings = value
        .try_into()
        .map_err(|_| anyhow!("invalid retry settings"))?;
    let delay = |value: Option<String>, default, field| match value {
        None => Ok(default),
        Some(text) => crate::module::positive_duration(&text)
            .and_then(|d| u32::try_from(d.as_millis()).ok())
            .with_context(|| {
                format!("retry.{field} must be a positive duration such as 50ms or 1s")
            }),
    };
    let initial_delay_ms = delay(
        settings.initial_delay,
        defaults.initial_delay_ms,
        "initial_delay",
    )?;
    let max_delay_ms = delay(settings.max_delay, defaults.max_delay_ms, "max_delay")?;
    ensure!(
        initial_delay_ms <= max_delay_ms,
        "retry.initial_delay exceeds retry.max_delay"
    );
    let multiplier = settings
        .multiplier
        .unwrap_or(f64::from(defaults.multiplier.get()));
    let multiplier = NonZeroU32::new(multiplier as u32)
        .filter(|n| f64::from(n.get()) == multiplier)
        .context("retry.multiplier must be a positive integer")?;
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

fn auth_env(fields: &mut Table) -> Result<Option<DatabaseAuthEnv>> {
    let username = take_string(fields, "username_env")?;
    let password = take_string(fields, "password_env")?;
    match (username, password) {
        (None, None) => Ok(None),
        (Some(username_env), Some(password_env)) => {
            for (field, name) in [
                ("username_env", &username_env),
                ("password_env", &password_env),
            ] {
                ensure!(
                    !name.contains(['=', '\0']),
                    "{field} must name an environment variable"
                );
            }
            Ok(Some(DatabaseAuthEnv {
                username_env,
                password_env,
            }))
        }
        _ => bail!("username_env and password_env must be set together"),
    }
}

pub(crate) fn parse_endpoint(raw: &str) -> Result<Url> {
    let invalid = "endpoint must be an absolute WebSocket or HTTP URL with a host";
    let (scheme, address) = raw.split_once("://").context(invalid)?;
    let endpoint = Url::parse(raw).map_err(|_| anyhow!(invalid))?;
    ensure!(
        matches!(endpoint.scheme(), "ws" | "wss" | "http" | "https")
            && scheme.eq_ignore_ascii_case(endpoint.scheme())
            && endpoint.has_host()
            && !address.starts_with('/')
            && !raw.contains('\\'),
        "{invalid}"
    );
    ensure!(
        endpoint.username().is_empty() && endpoint.password().is_none(),
        "endpoint credentials must be configured using username_env and password_env"
    );
    Ok(endpoint)
}
