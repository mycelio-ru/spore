use crate::Result;
use crate::module::{JsOptions, Module};
use crate::scheduler::RestartConfig;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Deserialize)]
pub struct Scale {
    pub min: usize,
    pub max: usize,
}

impl Default for Scale {
    fn default() -> Self {
        Self { min: 1, max: 1 }
    }
}

pub struct InstanceGroup {
    pub id: String,
    pub module: Arc<Module>,
    pub js: JsOptions,
    pub vars: toml::Table,
    pub scale: Scale,
    pub restart: RestartConfig,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct InstanceId(pub(crate) u64);

#[derive(Debug)]
pub struct Instance {
    pub id: InstanceId,
    pub group_id: String,
}

impl From<InstanceId> for u64 {
    fn from(id: InstanceId) -> Self {
        id.0
    }
}

impl InstanceId {
    /// Allocates a unique ID for a running instance or a native channel worker.
    pub fn next() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_ID
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("exhausted instance IDs");
        Self(id)
    }
}

impl InstanceGroup {
    pub fn resolve(
        id: &str,
        module: &str,
        modules: &BTreeMap<String, Arc<Module>>,
        js: JsOptions,
    ) -> Result<Self> {
        if id.trim().is_empty() {
            return Err(crate::Error::GroupId);
        }
        let module = modules.get(module).ok_or_else(|| {
            crate::Error::ModuleUnknown({
                format!("instance group '{id}' references unknown module '{module}'")
            })
        })?;
        Ok(Self {
            id: id.into(),
            module: module.clone(),
            js: module.js.narrow(js)?,
            vars: Default::default(),
            scale: Default::default(),
            restart: Default::default(),
        })
    }

    pub fn new_instance(&self) -> Instance {
        Instance {
            id: InstanceId::next(),
            group_id: self.id.clone(),
        }
    }
}
