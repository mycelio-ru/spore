use crate::metrics::{Binding, MetricCatalog};
use anyhow::{Result, bail, ensure};
pub use inference::ModelProvider;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum ModelEngine {
    #[serde(rename = "onnxruntime")]
    OnnxRuntime,
    #[serde(rename = "openai-chat")]
    OpenAiChat,
    #[serde(rename = "openai-embeddings")]
    OpenAiEmbeddings,
}

#[derive(Debug, Clone)]
pub enum ModelConfig {
    OnnxRuntime {
        path: PathBuf,
        provider: ModelProvider,
    },
    OpenAiChat(Arc<llm::Model>),
    OpenAiEmbeddings(Arc<llm::Model>),
}

#[derive(Deserialize)]
pub(super) struct ModelDeclaration {
    #[serde(default)]
    metrics: Vec<Binding>,
    id: String,
    engine: ModelEngine,
    #[serde(flatten)]
    settings: toml::Table,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Onnx {
    path: String,
    provider: Option<String>,
    device_id: Option<i32>,
}

impl ModelDeclaration {
    fn resolve(
        mut self,
        config_dir: &Path,
        clients: &BTreeMap<String, super::http::HttpClient>,
        metrics: &mut MetricCatalog,
    ) -> Result<ModelConfig> {
        let api_key = self.settings.remove("api_key");
        if self.engine != ModelEngine::OnnxRuntime {
            ensure!(
                self.metrics.is_empty(),
                "ONNX metrics are not available for OpenAI models"
            );
            let key = api_key
                .map(|value| match value {
                    toml::Value::String(key) => Ok(key),
                    _ => bail!("api_key must be a string"),
                })
                .transpose()?;
            if self.engine == ModelEngine::OpenAiEmbeddings {
                for field in [
                    "stream",
                    "capabilities",
                    "max_context_tokens",
                    "token_counting",
                ] {
                    ensure!(
                        !self.settings.contains_key(field),
                        "{field} is not allowed for openai-embeddings"
                    );
                }
                let declaration: llm::Declaration = toml::Value::Table(self.settings).try_into()?;
                return Ok(ModelConfig::OpenAiEmbeddings(Arc::new(
                    declaration.resolve_embeddings(clients, key)?,
                )));
            }
            let chat: llm::Declaration = toml::Value::Table(self.settings).try_into()?;
            return Ok(ModelConfig::OpenAiChat(Arc::new(
                chat.resolve(clients, key)?,
            )));
        }
        ensure!(api_key.is_none(), "api_key is not allowed for onnxruntime");
        let model: Onnx = toml::Value::Table(self.settings).try_into()?;
        ensure!(!model.path.trim().is_empty(), "path must be nonempty");
        let provider = match model.provider.as_deref().unwrap_or("cpu") {
            "cpu" => {
                ensure!(
                    model.device_id.is_none(),
                    "device_id requires provider 'cuda'"
                );
                ModelProvider::Cpu
            }
            "cuda" => {
                let device_id = model.device_id.unwrap_or(0);
                ensure!(device_id >= 0, "device_id must be nonnegative");
                ModelProvider::Cuda { device_id }
            }
            provider => bail!("unknown provider '{provider}'"),
        };
        metrics.bind_model(&self.id, provider, self.metrics)?;
        Ok(ModelConfig::OnnxRuntime {
            path: config_dir.join(model.path),
            provider,
        })
    }
}

pub(super) fn resolve(
    declarations: Vec<ModelDeclaration>,
    config_dir: &Path,
    clients: &BTreeMap<String, super::http::HttpClient>,
    metrics: &mut MetricCatalog,
) -> Result<BTreeMap<String, ModelConfig>> {
    let mut models = BTreeMap::new();
    for model in declarations {
        let id = model.id.clone();
        ensure!(!id.trim().is_empty(), "model id must be nonempty");
        ensure!(!models.contains_key(&id), "duplicate model '{id}'");
        let settings = model
            .resolve(config_dir, clients, metrics)
            .map_err(|error| anyhow::anyhow!("model '{id}': {error:#}"))?;
        models.insert(id, settings);
    }
    Ok(models)
}
