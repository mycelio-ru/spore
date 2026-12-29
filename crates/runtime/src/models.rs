use inference::ModelProvider;
use std::path::PathBuf;
#[derive(Debug, Clone)]
pub enum ModelConfig {
    OnnxRuntime {
        path: PathBuf,
        provider: ModelProvider,
    },
    OpenAiChat(Arc<inference::llm::Model>),
    OpenAiEmbeddings(Arc<inference::llm::Model>),
}

use crate::Result;
use http::{ClientOptions, NamedClient};
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::Mutex;

pub enum LoadedModel {
    Onnx(Arc<Mutex<inference::Model>>),
    Embeddings {
        model: Arc<inference::llm::Model>,
        client: Arc<NamedClient>,
    },
    Chat {
        model: Arc<inference::llm::Model>,
        client: Arc<NamedClient>,
    },
}

pub type ModelRegistry = Arc<BTreeMap<String, Arc<LoadedModel>>>;

pub fn load_models(
    config: &BTreeMap<String, ModelConfig>,
    clients: &BTreeMap<String, Arc<NamedClient>>,
) -> Result<ModelRegistry> {
    let mut models = BTreeMap::new();
    let mut system = None;
    for (id, settings) in config {
        let model = match settings {
            ModelConfig::OnnxRuntime { path, provider } => {
                tracing::info!(model = %id, %provider, path = %path.display(), "Opening model");
                let session =
                    inference::Model::load_with_provider(path, *provider).map_err(|source| {
                        crate::Error::LoadModel(
                            format!("initialize model '{id}'"),
                            Box::new(source),
                        )
                    })?;
                tracing::info!(model = %id, path = %path.display(), "Loaded {} model", provider);
                LoadedModel::Onnx(Arc::new(Mutex::new(session)))
            }
            ModelConfig::OpenAiChat(model) | ModelConfig::OpenAiEmbeddings(model) => {
                let client = match &model.http_client {
                    Some(name) => clients.get(name).ok_or(crate::Error::ModelClient)?.clone(),
                    None => {
                        if system.is_none() {
                            system = Some(Arc::new(ClientOptions::default().build()?));
                        }
                        system.as_ref().unwrap().clone()
                    }
                };
                let model = model.clone();
                if matches!(settings, ModelConfig::OpenAiEmbeddings(_)) {
                    LoadedModel::Embeddings { model, client }
                } else {
                    LoadedModel::Chat { model, client }
                }
            }
        };
        models.insert(id.clone(), Arc::new(model));
    }
    Ok(Arc::new(models))
}
