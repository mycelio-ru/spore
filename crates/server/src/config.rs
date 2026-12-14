use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub struct Config {
    pub logging: LoggingConfig,
    pub runtime: runtime::config::Config,
}

#[derive(Deserialize)]
struct ConfigFile {
    logging: LoggingConfig,
    #[serde(flatten)]
    runtime: runtime::config::ConfigFile,
}

#[derive(Deserialize, Serialize)]
pub struct LoggingConfig {
    #[serde(default)]
    pub level: String,
}

impl Config {
    pub fn new(path: PathBuf) -> anyhow::Result<Self> {
        let content = fs::read_to_string(&path).context("Failed to read configuration file")?;
        let file: ConfigFile = toml::from_str(&content).map_err(|mut error: toml::de::Error| {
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
            anyhow::Error::new(error).context(context)
        })?;
        let runtime = file
            .runtime
            .resolve(path.parent().unwrap_or(Path::new("")))?;
        Ok(Self {
            logging: file.logging,
            runtime,
        })
    }
}
