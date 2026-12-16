use crate::metrics::{Binding, Entity, MetricCatalog};
use anyhow::{Context, Result, anyhow, bail, ensure};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use toml::{Table, Value};
use url::Url;

pub struct DatabaseConfig {
    pub namespace: String,
    pub database: String,
    pub mode: DatabaseMode,
}

pub enum DatabaseMode {
    External {
        endpoint: Url,
        auth: Option<DatabaseAuthEnv>,
    },
    Embedded {
        path: PathBuf,
    },
}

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

fn settings(mut fields: Table, config_dir: &Path) -> Result<DatabaseConfig> {
    let mode = take_string(&mut fields, "mode")?.context("missing mode")?;
    let namespace = take_string(&mut fields, "namespace")?.unwrap_or_else(|| "spore".into());
    let database = take_string(&mut fields, "database")?.unwrap_or_else(|| "spore".into());
    let backend = match mode.as_str() {
        "external" => {
            let raw = take_string(&mut fields, "endpoint")?.context("missing endpoint")?;
            let endpoint = parse_endpoint(&raw)?;
            let auth = auth_env(&mut fields)?;
            DatabaseMode::External { endpoint, auth }
        }
        "embedded" => {
            let path =
                take_string(&mut fields, "path")?.unwrap_or_else(|| "./data/database".into());
            DatabaseMode::Embedded {
                path: config_dir.join(path),
            }
        }
        _ => bail!("unknown mode (expected external or embedded)"),
    };
    if let Some(key) = fields.keys().next() {
        bail!("field '{key}' is not supported in {mode} mode");
    }
    Ok(DatabaseConfig {
        namespace,
        database,
        mode: backend,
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
