use std::fs;
use std::path::PathBuf;
use anyhow::Context;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub struct Config {
    pub logging: LoggingConfig,
}

#[derive(Deserialize, Serialize)]
pub struct LoggingConfig {
    #[serde(default)]
    pub level: String
}

impl Config {
    pub fn new(path: PathBuf) -> anyhow::Result<Self> {
        let content = fs::read_to_string(&path).context("Failed to read configuration file")?;
        let config = toml::from_str::<Self>(content.as_str()).context("Failed to parse configuration")?;
        Ok(config)
    }
}