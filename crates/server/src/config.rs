use crate::errors::{Error, Result};
#[path = "config/project.rs"]
mod project;
pub use agent::databases::DatabaseMode;

pub use inference::ModelProvider;
pub use project::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub struct Config {
    pub logging: LoggingConfig,
    pub project: Project,
}

#[derive(Deserialize, Serialize)]
pub struct LoggingConfig {
    #[serde(default)]
    pub level: String,
}

impl Config {
    pub fn new(path: PathBuf) -> Result<Self> {
        let content =
            fs::read_to_string(&path).map_err(|source| Error::ReadConfig(Box::new(source)))?;
        Self::parse(&content, path.parent().unwrap_or(Path::new("")), |name| {
            std::env::var(name).ok()
        })
    }

    pub fn parse(
        content: &str,
        dir: &Path,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Self> {
        let table: toml::Table =
            toml::from_str(content).map_err(|mut error: toml::de::Error| {
                // A source excerpt can expose credentials on the failing line.
                let line = error.span().map(|span| {
                    content
                        .bytes()
                        .take(span.start)
                        .filter(|&b| b == b'\n')
                        .count()
                        + 1
                });
                error.set_input(None);
                let context = match line {
                    Some(n) => format!("Failed to parse configuration at line {n}"),
                    None => "Failed to parse configuration".to_owned(),
                };
                Error::Syntax(context, error)
            })?;
        let (file, logging) = ConfigFile::from_table(table, lookup)?;
        let logging = logging
            .ok_or(Error::Logging)?
            .try_into()
            .map_err(|_| Error::LoggingType)?;
        let project = file.resolve(dir)?;
        Ok(Self { logging, project })
    }
}

#[test]
fn journal_binding_keeps_the_configured_js_limits() -> anyhow::Result<()> {
    use project::hooks::AgentHooks;
    use runtime::{
        Handlers,
        module::{JsOptions, Module},
    };
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::{collections::BTreeMap, sync::Arc, time::Duration};
    let module = Arc::new(Module {
        name: "checks".into(),
        entrypoint: "checks.js".into(),
        js: JsOptions::default(),
    });
    let config: AgentHooks = toml::from_str(
        r#"
        [[before_tool]]
        module = "checks"
        handler = "allow"
        [[before_tool]]
        module = "checks"
        handler = "allow"
        limits.execution_timeout = "1s"
    "#,
    )?;
    let modules = BTreeMap::from([(module.name.clone(), module)]);
    let mut handlers = Handlers::new();
    let hooks = config.resolve(&modules, &mut handlers)?;
    assert_eq!(handlers.len(), 2);
    for (hook, seconds) in hooks.iter().zip([5, 1]) {
        let (module, js) = &handlers[&hook.binding];
        assert_eq!(
            js.limits.execution_timeout,
            Some(Duration::from_secs(seconds))
        );
        let old = json!(["beforeTool", module.name, "allow", js, false]);
        assert_eq!(
            hook.recovery_id(),
            format!("{:x}", Sha256::digest(old.to_string()))
        );
    }
    Ok(())
}
