pub(crate) use agent::registry::*;
mod host;
use crate::{
    Settings,
    instance::{Instance, InstanceGroup, InstanceId},
};
pub(crate) fn track(registry: &Registry, group: &InstanceGroup, id: InstanceId) {
    if group.scale.max == 1 {
        registry.track_persistent_group(
            &group.id,
            id.0,
            group.js.enabled(crate::module::Capability::Agent),
        );
    }
}

pub(super) fn caller(
    config: &Settings,
    initial: &[Instance],
    subject: &str,
) -> Option<crate::access::Access> {
    if let Some(id) = subject.strip_prefix("principal:") {
        return config.access.principal(id);
    }
    if let Some(id) = subject.strip_prefix("agent:") {
        return config
            .agents
            .contains_key(id)
            .then(|| config.access.agent(id));
    }
    let instance = initial
        .iter()
        .find(|i| subject == format!("instance:{}", i.id.0))?;
    Some(config.access.instance(&instance.group_id, instance.id))
}
