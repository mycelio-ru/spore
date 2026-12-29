use crate::Result;
use crate::{Settings, instance::InstanceGroup};
use std::collections::BTreeMap;
use std::rc::Rc;
use tokio::sync::{mpsc, oneshot};

/// Keeps a server runtime ready for new groups, including before its first launch.
pub struct Controller(pub(super) mpsc::Sender<AddGroup>);

impl Controller {
    /// Start a group with the module's defaults and no extra grants.
    pub async fn add_group(&self, id: &str, module: &str) -> Result<()> {
        let (reply, result) = oneshot::channel();
        self.0
            .send(AddGroup {
                id: id.into(),
                module: module.into(),
                reply,
            })
            .await
            .map_err(|_| crate::Error::Stopped)?;
        result
            .await
            .map_err(|source| crate::Error::ControlStopped(Box::new(source)))?
    }
}

pub(super) struct AddGroup {
    id: String,
    module: String,
    pub reply: oneshot::Sender<Result<()>>,
}

impl AddGroup {
    pub fn resolve(
        &self,
        config: &Settings,
        groups: &BTreeMap<String, Rc<InstanceGroup>>,
    ) -> Result<InstanceGroup> {
        let id = &self.id;
        if groups.contains_key(id) {
            return Err(crate::Error::DuplicateGroupId(format!(
                "duplicate instance group '{id}'"
            )));
        }
        InstanceGroup::resolve(id, &self.module, &config.modules, Default::default())
    }
}
