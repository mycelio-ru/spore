use crate::config::{ModelConfig, ModelEngine};
use anyhow::{Context, Result};
use inference::Model;
use std::{collections::BTreeMap, rc::Rc, sync::Arc};
use tokio::sync::Mutex;

/// Each context shares the registry; workers can take a single session handle.
pub(crate) type ModelRegistry = Rc<BTreeMap<String, Arc<Mutex<Model>>>>;

pub(crate) fn load_models(config: &BTreeMap<String, ModelConfig>) -> Result<ModelRegistry> {
    let mut models = BTreeMap::new();
    for (id, settings) in config {
        tracing::info!(model = %id, provider = %settings.provider, path = %settings.path.display(), "Opening model");
        let session = match settings.engine {
            ModelEngine::OnnxRuntime => {
                Model::load_with_provider(&settings.path, settings.provider)
            }
        }
        .with_context(|| format!("initialize model '{id}'"))?;
        tracing::info!(model = %id, path = %settings.path.display(), "Loaded {} model", settings.provider);
        models.insert(id.clone(), Arc::new(Mutex::new(session)));
    }
    Ok(Rc::new(models))
}
