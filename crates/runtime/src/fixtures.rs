use crate::{
    AccessManager, ChannelConfig, ChannelType, Settings, bindings,
    instance::InstanceGroup,
    models,
    module::{JsOptions, Module},
};
use anyhow::Result;
use std::{path::Path, sync::Arc};

impl Settings {
    pub(crate) fn fixture(dir: &Path, threads: usize) -> Result<Self> {
        Ok(Self {
            module_dir: dir.into(),
            instance_threads: std::num::NonZeroU32::new(threads.try_into()?),
            access: Arc::new(AccessManager::resolve(
                Default::default(),
                vec![],
                vec![],
                vec![],
                vec![],
                |_, _| true,
            )?),
            agents: Default::default(),
            tools: Default::default(),
            instance_tools: Default::default(),
            http_servers: Default::default(),
            metrics: Default::default(),
            modules: Default::default(),
            groups: Default::default(),
            handlers: Default::default(),
            instance_hooks: Default::default(),
            channels: Default::default(),
            pipes: Default::default(),
        })
    }

    pub(crate) fn module(&mut self, name: &str, file: &str, js: JsOptions) {
        let module = Module {
            name: name.into(),
            entrypoint: self.module_dir.join(file),
            js,
        };
        assert!(self.modules.insert(name.into(), Arc::new(module)).is_none());
    }

    pub(crate) fn group(
        &mut self,
        id: &str,
        module: &str,
        js: JsOptions,
    ) -> Result<&mut InstanceGroup> {
        let group = InstanceGroup::resolve(id, module, &self.modules, js)?;
        assert!(!self.groups.contains_key(id));
        Ok(self.groups.entry(id.into()).or_insert(group))
    }

    pub(crate) fn channel(&mut self, id: &str, capacity: usize) {
        let config = ChannelConfig {
            kind: ChannelType::Message,
            buffer: channel::Buffer::Block(capacity),
            publish: true,
        };
        assert!(self.channels.insert(id.into(), config).is_none());
    }
}

pub(crate) fn strict(
    groups: &[(&str, &str)],
    agents: &[(&str, &str)],
) -> Result<Arc<AccessManager>> {
    fn assignments(entries: &[(&str, &str)]) -> Result<Vec<access::Assignment>> {
        entries
            .iter()
            .map(|&(id, grants)| Ok((id.into(), vec![], toml::from_str(grants)?)))
            .collect()
    }
    Ok(Arc::new(AccessManager::resolve(
        toml::from_str("mode='strict'")?,
        vec![],
        vec![],
        assignments(groups)?,
        assignments(agents)?,
        |_, _| true,
    )?))
}

pub(crate) fn agent(name: &str, access: &AccessManager) -> Result<bindings::Resources> {
    let model = Arc::new(
        toml::from_str::<inference::llm::Declaration>(
            "model='Qwen'\nbase_url='https://example.invalid/v1/'",
        )?
        .resolve(&Default::default(), None)?,
    );
    let settings = agent::registry::Settings::for_test(name, &model, None)?;
    let agents = agent::registry::Builder {
        agents: &[(name.into(), settings)].into(),
        access,
        models: [("chat".into(), model.clone())].into(),
        memories: &Default::default(),
        databases: &Default::default(),
        tools: Default::default(),
        max_temporary_agents: 64,
    }
    .build(&Default::default(), &Default::default())?;
    let models = models::load_models(
        &[("chat".into(), models::ModelConfig::OpenAiChat(model))].into(),
        &Default::default(),
    )?;
    Ok(bindings::Resources {
        agents,
        shared: bindings::Shared {
            models,
            ..Default::default()
        },
        ..Default::default()
    })
}
