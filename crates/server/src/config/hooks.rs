use crate::errors::{Error, Result};
use agent::hooks::{Hook, Point};
use runtime::{
    Handlers,
    module::{Capability, JsLimits, Module},
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstanceHooks {
    #[serde(default)]
    before_start: Vec<Binding>,
    #[serde(default)]
    after_ready: Vec<Binding>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    module: String,
    handler: String,
    capabilities: Option<BTreeSet<Capability>>,
    #[serde(default)]
    limits: JsLimits,
    #[serde(default)]
    background: bool,
}

impl InstanceHooks {
    pub fn resolve(
        self,
        modules: &BTreeMap<String, Arc<Module>>,
        handlers: &mut Handlers,
    ) -> Result<Vec<Hook>> {
        resolve(
            [
                (Point::BeforeStart, self.before_start),
                (Point::AfterReady, self.after_ready),
            ],
            modules,
            handlers,
        )
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolHooks {
    #[serde(default)]
    before_tool: Vec<Binding>,
    #[serde(default)]
    after_tool: Vec<Binding>,
}

impl ToolHooks {
    pub fn resolve(
        self,
        modules: &BTreeMap<String, Arc<Module>>,
        handlers: &mut Handlers,
    ) -> Result<Arc<[Hook]>> {
        Ok(resolve(
            [
                (Point::BeforeTool, self.before_tool),
                (Point::AfterTool, self.after_tool),
            ],
            modules,
            handlers,
        )?
        .into())
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentHooks {
    before_start: Vec<Binding>,
    after_ready: Vec<Binding>,
    before_delegate: Vec<Binding>,
    after_delegate: Vec<Binding>,
    before_fork: Vec<Binding>,
    after_fork: Vec<Binding>,
    before_dispose: Vec<Binding>,
    after_dispose: Vec<Binding>,
    before_run: Vec<Binding>,
    after_run: Vec<Binding>,
    on_pause: Vec<Binding>,
    on_resume: Vec<Binding>,
    on_cancel: Vec<Binding>,
    before_step: Vec<Binding>,
    after_step: Vec<Binding>,
    before_model: Vec<Binding>,
    after_model: Vec<Binding>,
    before_tool: Vec<Binding>,
    after_tool: Vec<Binding>,
}

impl AgentHooks {
    pub fn resolve(
        self,
        modules: &BTreeMap<String, Arc<Module>>,
        handlers: &mut Handlers,
    ) -> Result<Arc<[Hook]>> {
        Ok(resolve(
            [
                (Point::BeforeStart, self.before_start),
                (Point::AfterReady, self.after_ready),
                (Point::BeforeDelegate, self.before_delegate),
                (Point::AfterDelegate, self.after_delegate),
                (Point::BeforeFork, self.before_fork),
                (Point::AfterFork, self.after_fork),
                (Point::BeforeDispose, self.before_dispose),
                (Point::AfterDispose, self.after_dispose),
                (Point::BeforeRun, self.before_run),
                (Point::AfterRun, self.after_run),
                (Point::OnPause, self.on_pause),
                (Point::OnResume, self.on_resume),
                (Point::OnCancel, self.on_cancel),
                (Point::BeforeStep, self.before_step),
                (Point::AfterStep, self.after_step),
                (Point::BeforeModel, self.before_model),
                (Point::AfterModel, self.after_model),
                (Point::BeforeTool, self.before_tool),
                (Point::AfterTool, self.after_tool),
            ],
            modules,
            handlers,
        )?
        .into())
    }
}

fn resolve(
    groups: impl IntoIterator<Item = (Point, Vec<Binding>)>,
    modules: &BTreeMap<String, Arc<Module>>,
    handlers: &mut Handlers,
) -> Result<Vec<Hook>> {
    groups
        .into_iter()
        .flat_map(|(point, bindings)| bindings.into_iter().map(move |binding| (point, binding)))
        .map(|(point, binding)| {
            if !(!point.before() || !binding.background) {
                return Err(Error::Background(format!(
                    "{} cannot run in background",
                    point.name()
                )));
            }
            let module = modules.get(&binding.module).ok_or_else(|| {
                Error::HookModule(format!("unknown hook module '{}'", binding.module))
            })?;
            if binding.handler.trim().is_empty() {
                return Err(Error::HookHandler);
            }
            let mut js = module.js.handler(binding.capabilities, binding.limits)?;
            js.limits
                .execution_timeout
                .get_or_insert(Duration::from_secs(5));
            use sha2::{Digest, Sha256};
            // Journals identify a hook by its full configuration, including JS limits.
            let spec = json!([
                point.name(),
                module.name,
                binding.handler,
                js,
                binding.background
            ]);
            let id = format!("{:x}", Sha256::digest(spec.to_string()));
            handlers.insert(id.clone(), (module.clone(), js));
            Ok(Hook {
                point,
                module: binding.module,
                handler: binding.handler,
                binding: id,
                background: binding.background,
            })
        })
        .collect()
}
