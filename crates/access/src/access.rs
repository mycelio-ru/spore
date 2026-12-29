use crate::{Error, Result};
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tokio::sync::watch;

#[derive(Clone, Copy, Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Disabled,
    Permissive,
    Strict,
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Audit {
    Disabled,
    #[default]
    Denied,
    All,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    mode: Mode,
    audit: Audit,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    id: String,
    actions: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Grants {
    volume: Vec<Grant>,
    model: Vec<Grant>,
    memory: Vec<Grant>,
    tool: Vec<Grant>,
    agent: Vec<Grant>,
    channel: Vec<Grant>,
    database: Vec<Grant>,
    metric: Vec<Grant>,
    #[serde(rename = "http-client")]
    http_client: Vec<Grant>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Role {
    id: String,
    #[serde(flatten)]
    grants: Grants,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Principal {
    id: String,
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    access: Grants,
    #[serde(default)]
    attributes: toml::Table,
}

type Rights = BTreeMap<String, BTreeSet<String>>;

fn actions(kind: &str) -> &'static [&'static str] {
    match kind {
        "volume" => &["list", "read", "write"],
        "agent" => &[
            "view", "run", "delegate", "fork", "manage", "emit", "send", "approve", "delete",
        ],
        "tool" => &["view", "call"],
        "model" => &["view", "run"],
        "memory" => &["read", "write", "delete", "manage", "clone"],
        "channel" => &["send", "recv", "manage"],
        "database" => &["read", "write", "manage"],
        "metric" => &["read", "write"],
        "http-client" => &["request"],
        _ => &[],
    }
}

fn validate_id(id: &str) -> Result<()> {
    if !(!id.trim().is_empty() && !id.contains('*')) {
        return Err(Error::InvalidId(id.to_owned()));
    }
    Ok(())
}

pub type Assignment = (String, Vec<String>, Grants);

/// Shared by the runtime and its trusted host. Grants originate in the project config.
pub struct AccessManager {
    agents: BTreeMap<String, watch::Sender<Rights>>,
    settings: Settings,
    groups: BTreeMap<String, watch::Sender<Rights>>,
    // Configured identities are not authenticated by a JS-supplied ID.
    principals: BTreeMap<String, (toml::Table, watch::Sender<Rights>)>,
}

impl AccessManager {
    pub fn resolve(
        settings: Settings,
        roles: Vec<Role>,
        principals: Vec<Principal>,
        groups: Vec<Assignment>,
        agents: Vec<Assignment>,
        known: impl Fn(&str, &str) -> bool,
    ) -> Result<Self> {
        let compile = |grants: Grants| -> Result<Rights> {
            let mut rights = Rights::new();
            for (kind, entries) in [
                ("volume", grants.volume),
                ("tool", grants.tool),
                ("agent", grants.agent),
                ("model", grants.model),
                ("memory", grants.memory),
                ("channel", grants.channel),
                ("database", grants.database),
                ("metric", grants.metric),
                ("http-client", grants.http_client),
            ] {
                for grant in entries {
                    let id = grant.id;
                    validate_id(&id)?;
                    if !known(kind, &id) {
                        return Err(Error::UnknownResource(kind, id));
                    }
                    if grant.actions.is_empty() {
                        return Err(Error::EmptyActions(kind, id));
                    }
                    let allowed = rights.entry(format!("{kind}:{id}")).or_default();
                    for action in grant.actions {
                        if !actions(kind).contains(&action.as_str()) {
                            return Err(Error::Action(action, format!("{kind}:{id}")));
                        }
                        allowed.insert(action);
                    }
                }
            }
            Ok(rights)
        };
        let mut definitions = BTreeMap::new();
        for Role { id, grants } in roles {
            validate_id(&id)?;
            let rights = compile(grants)?;
            if definitions.insert(id.clone(), rights).is_some() {
                return Err(Error::DuplicateRole(id));
            }
        }
        let assign = |names: Vec<String>, direct: Grants| -> Result<Rights> {
            let mut rights = compile(direct)?;
            for name in names {
                let role = definitions
                    .get(&name)
                    .ok_or_else(|| Error::UnknownRole(name))?;
                for (key, values) in role {
                    rights
                        .entry(key.clone())
                        .or_default()
                        .extend(values.iter().cloned());
                }
            }
            Ok(rights)
        };
        let mut accounts = BTreeMap::new();
        for Principal {
            id,
            roles,
            access,
            attributes,
        } in principals
        {
            validate_id(&id)?;
            let rights = assign(roles, access)?;
            if !(accounts
                .insert(id.clone(), (attributes, watch::channel(rights).0))
                .is_none())
            {
                return Err(Error::DuplicatePrincipal(id));
            };
        }
        let assignments = |items: Vec<Assignment>| -> Result<BTreeMap<_, _>> {
            items
                .into_iter()
                .map(|(id, roles, direct)| Ok((id, watch::channel(assign(roles, direct)?).0)))
                .collect()
        };
        Ok(Self {
            settings,
            groups: assignments(groups)?,
            agents: assignments(agents)?,
            principals: accounts,
        })
    }

    /// Revoke one effective grant until this runtime stops. Only strict mode enforces
    /// revocation. Returns false if the subject already lacks this permission.
    pub fn revoke(&self, subject: &str, resource: &str, action: &str) -> Result<bool> {
        if self.settings.mode != Mode::Strict {
            return Err(Error::StrictModeRequired);
        }
        let policy = match subject.split_once(':') {
            Some(("principal", id)) => self.principals.get(id).map(|(_, rights)| rights),
            Some(("group", id)) => self.groups.get(id),
            Some(("agent", id)) => self.agents.get(id),
            _ => None,
        }
        .ok_or_else(|| Error::UnknownSubject(subject.to_owned()))?;
        let (kind, id) = resource.split_once(':').ok_or(Error::InvalidResource)?;
        validate_id(id)?;
        if !actions(kind).contains(&action) {
            return Err(Error::Action(action.into(), resource.into()));
        }
        let changed = policy.send_if_modified(|rights| {
            let Some(grants) = rights.get_mut(resource) else {
                return false;
            };
            if !grants.remove(action) {
                return false;
            }
            if grants.is_empty() {
                rights.remove(resource);
            }
            true
        });
        if changed && self.settings.audit == Audit::All {
            tracing::info!(target: "access", subject, resource, action, "permission revoked");
        }
        Ok(changed)
    }

    pub fn instance(&self, group: &str, id: impl Into<u64>) -> Access {
        Access {
            snapshots: Default::default(),
            delegation: None,
            settings: self.settings,
            subject: format!("instance:{}", id.into()),
            // Groups added after startup have no configured grants.
            rights: self.groups.get(group).cloned().into_iter().collect(),
        }
    }

    pub fn agent(&self, id: &str) -> Access {
        Access {
            snapshots: Default::default(),
            delegation: None,
            settings: self.settings,
            subject: format!("agent:{id}"),
            rights: Arc::from([self.agents[id].clone()]),
        }
    }

    pub fn principal(&self, id: &str) -> Option<Access> {
        Some(Access {
            snapshots: Default::default(),
            delegation: None,
            settings: self.settings,
            subject: format!("principal:{id}"),
            rights: Arc::from([self.principals.get(id)?.1.clone()]),
        })
    }

    pub fn anonymous(&self) -> Access {
        Access {
            snapshots: Default::default(),
            delegation: None,
            settings: self.settings,
            subject: "anonymous".into(),
            rights: Default::default(),
        }
    }
}

#[derive(Clone, Default)]
pub struct Access {
    settings: Settings,
    pub subject: String,
    delegation: Option<(String, String)>,
    // These private IDs belong to one JS context. Delegation never forwards them.
    snapshots: Arc<BTreeSet<String>>,
    // Every participant must still authorize the operation, including after delegation.
    rights: Arc<[watch::Sender<Rights>]>,
}

#[derive(Clone)]
pub enum AgentAuthority {
    Configured(String),
    Creator(String),
}

impl Access {
    pub fn is_direct(&self) -> bool {
        self.delegation.is_none()
    }

    pub fn is_instance(&self) -> bool {
        self.delegation.is_none() && self.subject.starts_with("instance:")
    }

    pub fn agent_action(&self, authority: &AgentAuthority, id: &str, action: &str) -> bool {
        self.check_agent(authority, id, action, false)
    }

    pub fn check_agent(
        &self,
        authority: &AgentAuthority,
        id: &str,
        action: &str,
        explicit: bool,
    ) -> bool {
        if !actions("agent").contains(&action) {
            return false;
        }
        match authority {
            AgentAuthority::Configured(source) => {
                self.check(&format!("agent:{source}"), action, explicit)
            }
            AgentAuthority::Creator(owner) => self.decision(
                &format!("agent:{id}"),
                action,
                owner == self.initiator(),
                true,
            ),
        }
    }

    pub fn owns(&self, creator: &str, agent_id: &str, action: &str) -> bool {
        creator == self.initiator()
            || self.decision(&format!("agent:{agent_id}"), action, false, true)
    }

    pub fn initiator(&self) -> &str {
        self.delegation.as_ref().map_or(&self.subject, |(id, _)| id)
    }

    pub fn caller(&self) -> &str {
        self.delegation.as_ref().map_or(&self.subject, |(_, id)| id)
    }

    pub fn delegate(&self, executor: &Self) -> Self {
        let rights = if self.rights.is_empty() || executor.rights.is_empty() {
            Arc::default()
        } else {
            self.rights
                .iter()
                .chain(executor.rights.iter())
                .cloned()
                .collect()
        };
        Self {
            settings: self.settings,
            subject: executor.subject.clone(),
            snapshots: Default::default(),
            delegation: Some((self.initiator().to_owned(), self.subject.clone())),
            rights,
        }
    }

    pub fn dynamic_database(&self) -> bool {
        self.settings.mode == Mode::Disabled || self.decision("database", "connect", false, false)
    }

    pub fn own_snapshot(&mut self, id: String) {
        Arc::make_mut(&mut self.snapshots).insert(id);
    }

    pub fn owns_snapshot(&self, id: &str) -> bool {
        self.snapshots.contains(id)
    }

    fn granted(&self, resource: &str, action: &str) -> bool {
        if let Some(id) = resource.strip_prefix("memory:")
            && self.owns_snapshot(id)
        {
            return true;
        }
        !self.rights.is_empty()
            && self.rights.iter().all(|policy| {
                policy
                    .borrow()
                    .get(resource)
                    .is_some_and(|set| set.contains(action))
            })
    }

    pub fn permitted(&self, kind: &str, id: &str, action: &str) -> bool {
        self.settings.mode != Mode::Strict || self.granted(&format!("{kind}:{id}"), action)
    }

    pub async fn view_revoked(&self, agent: &str) {
        if self.settings.mode != Mode::Strict {
            return std::future::pending().await;
        }
        let resource = format!("agent:{agent}");
        // wait_for checks the current value, including a revoke just before subscribe().
        let mut changes: FuturesUnordered<_> = self
            .rights
            .iter()
            .map(|policy| async {
                let mut rx = policy.subscribe();
                let _ = rx
                    .wait_for(|rights| !rights.get(&resource).is_some_and(|s| s.contains("view")))
                    .await;
            })
            .collect();
        changes.next().await;
    }

    pub fn enforce(&self, kind: &str, id: &str, action: &str) -> bool {
        self.settings.mode == Mode::Disabled || self.check(&format!("{kind}:{id}"), action, false)
    }

    pub fn check(&self, resource: &str, action: &str, explicit: bool) -> bool {
        let Some((kind, id)) = resource.split_once(':') else {
            return false;
        };
        if id.is_empty() || !actions(kind).contains(&action) {
            return false;
        }
        if self.settings.mode == Mode::Disabled {
            return true;
        }
        let allowed = self.granted(resource, action);
        self.decision(resource, action, allowed, explicit)
    }

    fn decision(&self, resource: &str, action: &str, allowed: bool, explicit: bool) -> bool {
        let admitted = allowed || (!explicit && self.settings.mode == Mode::Permissive);
        if self.settings.audit == Audit::All || (!allowed && self.settings.audit == Audit::Denied) {
            tracing::info!(target: "access", initiator=%self.initiator(), caller=%self.caller(), executor=%self.subject, resource, action, allowed, admitted);
        }
        admitted
    }

    pub fn visible(&self, kind: &str, id: &str) -> bool {
        if self.settings.mode == Mode::Disabled {
            return true;
        }
        let resource = format!("{kind}:{id}");
        self.decision(
            &resource,
            "get",
            actions(kind)
                .iter()
                .any(|action| self.granted(&resource, action)),
            false,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_grants_are_local_and_do_not_follow_delegation() {
        let caller = Access {
            settings: Settings {
                mode: Mode::Strict,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut owner = caller.clone();
        owner.own_snapshot("copy".into());
        assert!(owner.enforce("memory", "copy", "write"));
        assert!(!owner.enforce("memory", "source", "write"));
        assert!(!owner.enforce("agent", "copy", "view"));
        assert!(!caller.enforce("memory", "copy", "read"));
        assert!(!owner.delegate(&caller).enforce("memory", "copy", "read"));
        assert!(!caller.delegate(&owner).enforce("memory", "copy", "read"));
    }

    #[test]
    fn new_group_without_assignments_has_no_grants() -> Result<()> {
        let manager = AccessManager::resolve(
            Settings {
                mode: Mode::Strict,
                ..Default::default()
            },
            vec![],
            vec![],
            vec![],
            vec![],
            |_, _| true,
        )?;
        let instance = manager.instance("later", 1u64);
        assert!(instance.is_instance());
        assert!(!instance.permitted("channel", "private", "recv"));
        Ok(())
    }

    #[test]
    fn revoke_requires_strict_mode() -> Result<()> {
        for mode in [Mode::Disabled, Mode::Permissive] {
            let manager = AccessManager::resolve(
                Settings {
                    mode,
                    ..Default::default()
                },
                vec![],
                vec![],
                vec![("app".into(), vec![], Grants::default())],
                vec![],
                |_, _| true,
            )?;
            assert!(manager.revoke("group:app", "agent:helper", "view").is_err());
        }
        Ok(())
    }
}
