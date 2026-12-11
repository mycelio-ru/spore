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
        let file: ConfigFile = toml::from_str(&content).context("Failed to parse configuration")?;
        let runtime = file
            .runtime
            .resolve(path.parent().unwrap_or(Path::new("")))?;
        Ok(Self {
            logging: file.logging,
            runtime,
        })
    }
}
