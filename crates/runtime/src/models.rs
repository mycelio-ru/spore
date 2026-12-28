use crate::config::ModelConfig;
use anyhow::{Context, Result};
use spore_http::{ClientOptions, NamedClient};
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::Mutex;

pub(crate) enum LoadedModel {
    Onnx(Arc<Mutex<inference::Model>>),
    Embeddings {
        model: Arc<llm::Model>,
        client: Arc<NamedClient>,
    },
    Chat {
        model: Arc<llm::Model>,
        client: Arc<NamedClient>,
    },
}

pub(crate) type ModelRegistry = Arc<BTreeMap<String, Arc<LoadedModel>>>;

pub(crate) fn load_models(
    config: &BTreeMap<String, ModelConfig>,
    clients: &BTreeMap<String, Arc<NamedClient>>,
) -> Result<ModelRegistry> {
    let mut models = BTreeMap::new();
    let mut system = None;
    for (id, settings) in config {
        let model = match settings {
            ModelConfig::OnnxRuntime { path, provider } => {
                tracing::info!(model = %id, %provider, path = %path.display(), "Opening model");
                let session = inference::Model::load_with_provider(path, *provider)
                    .with_context(|| format!("initialize model '{id}'"))?;
                tracing::info!(model = %id, path = %path.display(), "Loaded {} model", provider);
                LoadedModel::Onnx(Arc::new(Mutex::new(session)))
            }
            ModelConfig::OpenAiChat(model) | ModelConfig::OpenAiEmbeddings(model) => {
                let client = match &model.http_client {
                    Some(name) => clients
                        .get(name)
                        .context("missing model http-client")?
                        .clone(),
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
