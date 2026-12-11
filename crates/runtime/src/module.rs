use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Deserialize)]
pub struct Module {
    pub name: String,
    pub entrypoint: PathBuf,
}
