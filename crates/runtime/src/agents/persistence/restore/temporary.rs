use super::{Config, Instance, Registry, Store, queries, recovery, valid_id};
use crate::{
    access::Access,
    agents::{Agent, persistence::definition_hash},
};
use database::Object;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(in crate::agents) enum Source<'a> {
    Runtime(&'a Config, &'a [Instance]),
    Builder(&'a str, &'a Access, &'a Arc<Agent>),
}

impl Source<'_> {
    pub(super) fn builder(&self) -> Option<&str> {
        match self {
            Self::Runtime(..) => None,
            Self::Builder(id, ..) => Some(id),
        }
    }

    pub(super) fn caller(&self, who: &str) -> Option<Access> {
        match self {
            Self::Runtime(config, initial) => recovery::caller(config, initial, who),
            Self::Builder(_, caller, _) => {
                (caller.is_instance() && caller.initiator() == who).then(|| (*caller).clone())
            }
        }
    }
}

#[derive(Deserialize)]
struct Saved {
    parent_id: String,
    hash: String,
    definition: recovery::Fork,
}

struct Child {
    parent: String,
    caller: Access,
    agent: Arc<Agent>,
    hash: String,
}

// Resolving a path must not reserve IDs or start hooks until the entire task tree is safe.
pub(super) struct Agents<'a> {
    pub source: Source<'a>,
    pub(super) registry: &'a Registry,
    children: BTreeMap<String, Child>,
}

impl<'a> Agents<'a> {
    pub fn new(registry: &'a Registry, source: Source<'a>) -> Self {
        Self {
            registry,
            source,
            children: BTreeMap::new(),
        }
    }

    pub fn get(&self, id: &str) -> Option<&Arc<Agent>> {
        if let Source::Builder(name, _, agent) = &self.source
            && *name == id
        {
            return Some(agent);
        }
        self.registry
            .agents
            .get(id)
            .or_else(|| self.children.get(id).map(|child| &child.agent))
    }

    pub fn delegates_to(&self, owner: &str, target: &str) -> bool {
        self.children
            .get(target)
            .is_some_and(|child| child.parent == owner)
    }

    pub async fn resolve(
        &mut self,
        id: &str,
        hash: &str,
        caller: &Access,
        subject: &str,
    ) -> anyhow::Result<bool> {
        if self.registry.agents.contains_key(id) {
            return Ok(true);
        }
        let mut path = Vec::new();
        let mut seen = BTreeSet::new();
        let mut name = id.to_owned();
        while self.get(&name).is_none() {
            if !name.strip_prefix("temporary-").is_some_and(valid_id)
                || !seen.insert(name.clone())
                || seen.len() > self.registry.temporary_limit()
            {
                return Ok(false);
            }
            let mut params = Object::new();
            params.insert("name", name.clone());
            params.insert("creator", subject.to_owned());
            params.insert(
                "builder",
                self.source.builder().unwrap_or_default().to_owned(),
            );
            let mut rows: Vec<Saved> = queries::select(
                self.registry.system_database.as_ref().unwrap(),
                "LET $child = type::record('agent', $name);
                 SELECT record::id(agent.parent) AS parent_id, config_hash AS hash,
                    { model: model, instruction: instruction, tools: tools } AS definition
                 FROM type::record('agent_version', [$child, $child.current_version ?? 0])
                 WHERE agent = $child AND version = agent.current_version AND agent.kind = 'temporary'
                    AND agent.creator = $creator AND agent.parent != NONE
                    AND settings.builder = $builder AND settings.direct = true",
                params,
            )
            .await?;
            let Some(saved) = rows.pop() else {
                return Ok(false);
            };
            let parent = saved.parent_id.clone();
            path.push((name, saved));
            name = parent;
        }
        if self.registry.remotes.contains_key(&name)
            || self
                .children
                .get(&name)
                .is_some_and(|child| child.caller.initiator() != caller.initiator())
            || (self.source.builder().is_some() && self.registry.agents.contains_key(&name))
        {
            return Ok(false);
        }
        for (name, saved) in path.into_iter().rev() {
            let parent = self.get(&saved.parent_id).unwrap();
            if !["view", "fork"]
                .iter()
                .all(|op| caller.agent_action(&parent.authority, &saved.parent_id, op))
            {
                return Ok(false);
            }
            let Some(agent) = saved
                .definition
                .restore(parent, &name, caller, self.registry)
            else {
                return Ok(false);
            };
            let spec = self.registry.temporary_definition(
                &name,
                &agent,
                subject,
                Some((&saved.parent_id, parent)),
                self.source.builder(),
                true,
            );
            if definition_hash(&spec) != saved.hash {
                return Ok(false);
            }
            if let Ok(existing) = self.registry.live(&name)
                && (!self.registry.allows_target(
                    &saved.parent_id,
                    parent,
                    &name,
                    caller.initiator(),
                ) || recovery::Fork::capture(parent, &existing)
                    != recovery::Fork::capture(parent, &agent))
            {
                return Ok(false);
            }
            self.children.insert(
                name,
                Child {
                    parent: saved.parent_id,
                    agent: Arc::new(agent),
                    caller: caller.clone(),
                    hash: saved.hash,
                },
            );
        }
        if let Some(child) = self.children.get(id) {
            return Ok(child.hash == hash);
        }
        let spec = self.registry.temporary_definition(
            id,
            self.get(id).unwrap(),
            subject,
            None,
            Some(id),
            true,
        );
        Ok(definition_hash(&spec) == hash)
    }

    pub fn require<'b>(&'b self, id: &str, required: &mut BTreeSet<&'b str>) {
        let mut id = id;
        while let Some((key, child)) = self.children.get_key_value(id) {
            if !required.insert(key) {
                break;
            }
            id = &child.parent;
        }
    }

    pub fn install(&self, store: &mut Store, required: &BTreeSet<&str>) -> anyhow::Result<()> {
        for &id in required {
            let mut path = Vec::new();
            let mut name = id;
            while let Some(child) = self.children.get(name) {
                if self.registry.live(name).is_ok() {
                    break;
                }
                path.push((name, child));
                name = &child.parent;
            }
            for (name, child) in path.into_iter().rev() {
                self.registry.register_temporary(
                    store,
                    (*child.agent).clone(),
                    &child.caller,
                    Some(&child.parent),
                    Some(name.to_owned()),
                )?;
            }
        }
        Ok(())
    }
}
