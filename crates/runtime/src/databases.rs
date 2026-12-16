use crate::config::{DatabaseConfig, DatabaseMode};
use crate::metrics::MetricCatalog;
use anyhow::{Context, Result, bail};
use database::{Database, Timeouts};
use std::{collections::BTreeMap, rc::Rc, sync::Arc};

pub(crate) type Databases = Rc<BTreeMap<String, Arc<Database>>>;

pub(crate) async fn load(
    config: &BTreeMap<String, DatabaseConfig>,
    catalog: &MetricCatalog,
) -> Result<Databases> {
    let mut connections = BTreeMap::new();
    for (id, settings) in config {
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
        let open = catalog.databases.get(id).and_then(|m| m.open.as_ref());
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
        let db = db.with_context(|| format!("open database '{id}'"))?;
        connections.insert(id.clone(), Arc::new(db));
    }
    Ok(Rc::new(connections))
}
