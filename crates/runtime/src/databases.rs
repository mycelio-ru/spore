mod migrations;
#[cfg(test)]
pub(crate) mod tests;

use crate::config::{DatabaseConfig, DatabaseMode};
use crate::metrics::MetricCatalog;
use anyhow::{Context, Result, bail};
use database::{Database, Timeouts};
use std::{collections::BTreeMap, sync::Arc};

pub(crate) type Databases = Arc<BTreeMap<String, Arc<Database>>>;

pub(crate) async fn open_system(settings: &DatabaseConfig) -> Result<Database> {
    use database::OpenError;

    let db = open("runtime.database", settings, None)
        .await
        .map_err(|error| {
            // The SDK error chain can contain the endpoint and server response.
            let reason = match error.downcast_ref::<OpenError>() {
                Some(OpenError::Timeout(_)) => "connection timed out",
                Some(OpenError::Connection(_)) => "connection failed",
                Some(OpenError::Authentication(_)) => "authentication failed",
                Some(OpenError::Selection(_)) => "namespace/database selection failed",
                None => "credentials unavailable",
            };
            anyhow::anyhow!("runtime.database: {reason}")
        })?;
    migrations::apply(&db)
        .await
        .map_err(|error| anyhow::anyhow!("runtime.database: {error}"))?;
    Ok(db)
}

pub(crate) async fn load(
    config: &BTreeMap<String, DatabaseConfig>,
    catalog: &MetricCatalog,
) -> Result<Databases> {
    let mut connections = BTreeMap::new();
    for (id, settings) in config {
        let db = open(id, settings, Some(catalog)).await?;
        connections.insert(id.clone(), Arc::new(db));
    }
    Ok(Arc::new(connections))
}

pub(crate) async fn open(
    id: &str,
    settings: &DatabaseConfig,
    catalog: Option<&MetricCatalog>,
) -> Result<Database> {
    let DatabaseMode::External { endpoint, auth } = &settings.mode else {
        bail!("database '{id}': embedded engine is unavailable in this build");
    };
    let credentials = auth
        .as_ref()
        .map(|auth| -> Result<_> {
            let read = |name: &str| {
                std::env::var(name).with_context(|| {
                    format!("database '{id}': missing environment variable {name}")
                })
            };
            Ok((read(&auth.username_env)?, read(&auth.password_env)?))
        })
        .transpose()?;
    let open = catalog
        .and_then(|c| c.databases.get(id))
        .and_then(|m| m.open.as_ref());
    let _timer = open.map(|o| o.duration.start_timer());
    let db = Database::open(
        endpoint.as_str(),
        &settings.namespace,
        &settings.database,
        credentials
            .as_ref()
            .map(|(user, pass)| (user.as_str(), pass.as_str())),
        Timeouts::default(),
    )
    .await;
    if let Some(open) = open {
        use database::OpenError;
        let result = match &db {
            Ok(_) => "ok",
            Err(OpenError::Timeout(_)) => "timeout",
            Err(OpenError::Authentication(_)) => "authentication_error",
            Err(OpenError::Selection(_)) => "selection_error",
            Err(OpenError::Connection(_)) => "connection_error",
        };
        open.total.with_label_values(&[result]).inc();
    }
    db.map(|db| db.with_read_retry(settings.retry))
        .with_context(|| format!("open database '{id}'"))
}
