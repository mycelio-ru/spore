use crate::config::{ModelConfig, Project, ResourceSettings};
use crate::errors::{Error, Result};
use agent::{databases, memory, registry::Registry};
use runtime::{
    PreparedRuntime, Runtime, Settings, Subsystems, Volumes, models, signal_graph, signal_processor,
};
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::watch;

pub struct Builder {
    pub runtime: Runtime,
    pub resources: ResourceSettings,
}

impl Builder {
    pub fn new(project: Project) -> Self {
        Self {
            runtime: Runtime::new(project.settings),
            resources: project.resources,
        }
    }

    pub async fn run(self, stop: watch::Receiver<bool>) -> Result<()> {
        self.prepare(stop.clone())
            .await?
            .run(stop)
            .await
            .map_err(Into::into)
    }

    pub async fn prepare(self, stop: watch::Receiver<bool>) -> Result<PreparedRuntime> {
        let Self {
            runtime,
            resources: config,
        } = self;
        let settings = runtime.settings();
        let processors = signal_processor::load(&config.signal_processors)?;
        let volumes = config
            .volumes
            .iter()
            .map(|(id, volume)| {
                let instruments = settings.metrics.volume_metrics(id);
                let volume =
                    volume::Volume::open_with_metrics(&volume.path, volume.read_only, instruments)
                        .map_err(|source| {
                            Error::OpenVolume(
                                { format!("open volume '{id}' at {}", volume.path.display()) },
                                Box::new(source),
                            )
                        })?;
                Ok((id.clone(), Arc::new(volume)))
            })
            .collect::<Result<BTreeMap<_, _>>>()?;
        let volumes = Volumes::new(volumes);
        let databases = databases::load(&config.databases, |id| {
            settings.metrics.database_metrics(id)
        })
        .await?;
        let http_clients = config
            .http_clients
            .iter()
            .map(|(id, options)| {
                let client = options.build().map_err(|source| {
                    Error::BuildClient(format!("build http-client '{id}'"), Box::new(source))
                })?;
                Ok((id.clone(), Arc::new(client)))
            })
            .collect::<Result<BTreeMap<_, _>>>()?;
        let models = models::load_models(&config.models, &http_clients)?;
        let signals = Arc::new(signal_graph::Signals::new(
            signal_graph::Config {
                config_dir: &config.config_dir,
                signal_devices: &config.signal_devices,
                audio_inputs: &config.audio_inputs,
                audio_outputs: &config.audio_outputs,
                signal_graphs: &config.signal_graphs,
                pipes: &settings.pipes,
            },
            processors.clone(),
            runtime.stream_slots(),
            stop.clone(),
        )?);
        let mut agents = build_agents(settings, &config, &volumes, &http_clients)?;
        if let Some(settings) = &config.system_database {
            agents.system_database = Some(Arc::new(databases::open_system(settings).await?));
        }
        let embedding = if let Some(id) = &config.embedding_model {
            let Some(models::LoadedModel::Embeddings { model, client }) =
                models.get(id).map(Arc::as_ref)
            else {
                return Err(Error::EmbeddingModel(format!(
                    "missing embedding model '{id}'"
                )));
            };
            Some(memory::Embedding::new(id, model.clone(), client.clone()))
        } else {
            None
        };
        let memories =
            memory::Registry::open(config.memories, embedding, agents.system_database.as_ref())
                .await?;
        runtime
            .bind(
                Subsystems {
                    processors,
                    agents,
                    signals,
                    http_clients: Arc::new(http_clients),
                    volumes,
                    models,
                    databases,
                    memories,
                },
                &stop,
            )
            .await
            .map_err(Into::into)
    }
}

pub(crate) fn build_agents(
    settings: &Settings,
    config: &ResourceSettings,
    volumes: &Volumes,
    clients: &BTreeMap<String, Arc<http::NamedClient>>,
) -> crate::errors::Result<Registry> {
    agent::registry::Builder {
        agents: &settings.agents,
        access: &settings.access,
        max_temporary_agents: config.max_temporary_agents,
        models: config
            .models
            .iter()
            .filter_map(|(id, model)| match model {
                ModelConfig::OpenAiChat(model) => Some((id.clone(), model.clone())),
                _ => None,
            })
            .collect(),
        memories: &config.memories,
        databases: &config.databases,
        tools: settings
            .tools
            .iter()
            .map(|(id, t)| {
                (
                    id.clone(),
                    t.clone() as Arc<dyn agent::tools::Descriptor + Send + Sync>,
                )
            })
            .collect(),
    }
    .build(volumes, clients)
    .map_err(Into::into)
}
