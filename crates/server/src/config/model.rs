use crate::errors::{Error, Result};
pub use inference::ModelProvider;
use runtime::metrics::{Binding, MetricCatalog};
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path, sync::Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum ModelEngine {
    #[serde(rename = "onnxruntime")]
    OnnxRuntime,
    #[serde(rename = "openai-chat")]
    OpenAiChat,
    #[serde(rename = "openai-embeddings")]
    OpenAiEmbeddings,
}

pub use runtime::models::ModelConfig;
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
            if !self.metrics.is_empty() {
                return Err(Error::OnnxMetrics);
            }
            let key = api_key
                .map(|value| match value {
                    toml::Value::String(key) => Ok(key),
                    _ => Err(Error::KeyType),
                })
                .transpose()?;
            if self.engine == ModelEngine::OpenAiEmbeddings {
                for field in [
                    "stream",
                    "capabilities",
                    "max_context_tokens",
                    "token_counting",
                ] {
                    if self.settings.contains_key(field) {
                        return Err(Error::ModelField(format!(
                            "{field} is not allowed for openai-embeddings"
                        )));
                    }
                }
                let declaration: inference::llm::Declaration =
                    toml::Value::Table(self.settings).try_into()?;
                return Ok(ModelConfig::OpenAiEmbeddings(Arc::new(
                    declaration.resolve_embeddings(clients, key)?,
                )));
            }
            let chat: inference::llm::Declaration = toml::Value::Table(self.settings).try_into()?;
            return Ok(ModelConfig::OpenAiChat(Arc::new(
                chat.resolve(clients, key)?,
            )));
        }
        if api_key.is_some() {
            return Err(Error::OnnxKey);
        }
        let model: Onnx = toml::Value::Table(self.settings).try_into()?;
        if model.path.trim().is_empty() {
            return Err(Error::ModelPath);
        }
        let provider = match model.provider.as_deref().unwrap_or("cpu") {
            "cpu" => {
                if model.device_id.is_some() {
                    return Err(Error::ProviderRequired);
                }
                ModelProvider::Cpu
            }
            "cuda" => {
                let device_id = model.device_id.unwrap_or(0);
                if device_id < 0 {
                    return Err(Error::DeviceId);
                }
                ModelProvider::Cuda { device_id }
            }
            provider => {
                return Err(Error::Provider(format!("unknown provider '{provider}'")));
            }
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
        if id.trim().is_empty() {
            return Err(Error::ModelId);
        }
        if models.contains_key(&id) {
            return Err(Error::ModelDuplicate(format!("duplicate model '{id}'")));
        }
        let settings = model
            .resolve(config_dir, clients, metrics)
            .map_err(|error| Error::ModelConfig(format!("model '{id}': {error:#}")))?;
        models.insert(id, settings);
    }
    Ok(models)
}
