use crate::errors::{Error, Result};
use ::agent::hooks::Hook;
use runtime::{
    instance::{InstanceGroup, Scale},
    metrics::{Binding, Entity, MetricCatalog},
    module::Module,
    scheduler::RestartConfig,
};
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path, sync::Arc};

#[derive(Deserialize)]
pub(super) struct ModuleDeclaration {
    #[serde(flatten)]
    module: Module,
    #[serde(default)]
    metrics: Vec<Binding>,
}

#[derive(Deserialize)]
pub(super) struct GroupConfig {
    #[serde(default)]
    tools: Vec<String>,
    #[serde(default)]
    hooks: super::hooks::InstanceHooks,
    #[serde(default)]
    js: runtime::module::JsOptions,
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    access: access::Grants,
    #[serde(default)]
    metrics: Vec<Binding>,
    id: String,
    module: String,
    #[serde(default)]
    vars: Vec<toml::Table>,
    #[serde(default)]
    scheduler: Vec<SchedulerConfig>,
}

#[derive(Default, Deserialize)]
struct SchedulerConfig {
    #[serde(flatten)]
    scale: Scale,
    #[serde(default)]
    restart: RestartConfig,
}

pub(super) fn modules(
    declarations: Vec<ModuleDeclaration>,
    module_dir: &Path,
    metrics: &mut MetricCatalog,
) -> Result<BTreeMap<String, Arc<Module>>> {
    let mut modules = BTreeMap::new();
    for declaration in declarations {
        let mut module = declaration.module;
        module.js = runtime::module::JsOptions::default().narrow(module.js)?;
        metrics.bind(Entity::Module, &module.name, declaration.metrics)?;
        if module.entrypoint.as_os_str().is_empty() {
            return Err(Error::Entrypoint(format!(
                "module '{}' has an empty entrypoint",
                module.name
            )));
        }
        if modules.contains_key(&module.name) {
            return Err(Error::ModuleDuplicate(format!(
                "duplicate module '{}'",
                module.name
            )));
        }
        module.entrypoint = module_dir.join(module.entrypoint);
        modules.insert(module.name.clone(), Arc::new(module));
    }
    Ok(modules)
}

pub(super) struct Groups {
    pub groups: BTreeMap<String, InstanceGroup>,
    pub instance_hooks: BTreeMap<String, Vec<Hook>>,
    pub instance_tools: BTreeMap<String, Vec<String>>,
    pub assignments: Vec<access::Assignment>,
}

pub(super) fn groups(
    declarations: Vec<GroupConfig>,
    modules: &BTreeMap<String, Arc<Module>>,
    handlers: &mut runtime::Handlers,
    metrics: &mut MetricCatalog,
) -> Result<Groups> {
    let mut instance_tools = BTreeMap::new();
    let mut groups = BTreeMap::new();
    let mut instance_hooks = BTreeMap::new();
    let mut assignments = Vec::new();
    for group in declarations {
        assignments.push((group.id.clone(), group.roles, group.access));
        let id = group.id;
        metrics.bind(Entity::Instance, &id, group.metrics)?;
        if groups.contains_key(&id) {
            return Err(Error::GroupDuplicate(format!(
                "duplicate instance group '{id}'"
            )));
        }
        let mut resolved = InstanceGroup::resolve(&id, &group.module, modules, group.js)?;
        let mut schedulers = group.scheduler.into_iter();
        let SchedulerConfig { scale, restart } = schedulers.next().unwrap_or_default();
        if schedulers.next().is_some() {
            return Err(Error::Scheduler(format!(
                "multiple scheduler entries for instance group '{id}'"
            )));
        }
        if scale.min > scale.max {
            return Err(Error::Scale(format!(
                "min exceeds max for instance group '{id}'"
            )));
        }

        resolved.scale = scale;
        resolved.restart = restart;
        for (key, value) in group.vars.into_iter().flatten() {
            if resolved.vars.contains_key(&key) {
                return Err(Error::VariableDuplicate(format!(
                    "duplicate variable '{key}' for instance group '{id}'"
                )));
            }
            resolved.vars.insert(key, value);
        }
        if !group.tools.is_empty() {
            if !resolved.js.enabled(runtime::module::Capability::Tool) {
                return Err(Error::GroupTools(format!(
                    "group '{id}' requires tool capability"
                )));
            }
            instance_tools.insert(id.clone(), group.tools);
        }
        let hooks = group.hooks.resolve(modules, handlers)?;
        if !hooks.is_empty() {
            instance_hooks.insert(id.clone(), hooks);
        }
        groups.insert(id, resolved);
    }
    Ok(Groups {
        groups,
        instance_hooks,
        instance_tools,
        assignments,
    })
}
