use crate::metrics::{Binding, MetricCatalog};
use anyhow::{Result, bail, ensure};
pub use inference::ModelProvider;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelEngine {
    OnnxRuntime,
}

#[derive(Debug)]
pub struct ModelConfig {
    pub engine: ModelEngine,
    pub path: PathBuf,
    pub provider: ModelProvider,
}

#[derive(Deserialize)]
pub(super) struct ModelDeclaration {
    #[serde(default)]
    metrics: Vec<Binding>,
    id: String,
    engine: ModelEngine,
    path: String,
    provider: Option<String>,
    device_id: Option<i32>,
}

pub(super) fn resolve(
    declarations: Vec<ModelDeclaration>,
    config_dir: &Path,
    metrics: &mut MetricCatalog,
) -> Result<BTreeMap<String, ModelConfig>> {
    let mut models = BTreeMap::new();
    for model in declarations {
        let id = model.id;
        ensure!(!id.trim().is_empty(), "model id must be nonempty");
        ensure!(
            !model.path.trim().is_empty(),
            "model '{id}': path must be nonempty"
        );
        ensure!(!models.contains_key(&id), "duplicate model '{id}'");

        let provider = match model.provider.as_deref().unwrap_or("cpu") {
            "cpu" => {
                ensure!(
                    model.device_id.is_none(),
                    "model '{id}': device_id requires provider 'cuda'"
                );
                ModelProvider::Cpu
            }
            "cuda" => {
                let device_id = model.device_id.unwrap_or(0);
                ensure!(
                    device_id >= 0,
                    "model '{id}': device_id must be nonnegative"
                );
                ModelProvider::Cuda { device_id }
            }
            provider => bail!("model '{id}': unknown provider '{provider}'"),
        };
        metrics.bind_model(&id, provider, model.metrics)?;
        models.insert(
            id,
            ModelConfig {
                engine: model.engine,
                path: config_dir.join(model.path),
                provider,
            },
        );
    }
    Ok(models)
}
