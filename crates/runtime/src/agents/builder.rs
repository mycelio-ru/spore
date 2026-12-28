//! Temporary agent construction on the registry owner.
use super::{Agent, Backend, Registry};
use crate::{
    access::{self, Access, AgentAuthority},
    config::AgentConfig,
    error::SporeError,
    tools::{Selection, builtin},
};
use std::sync::Arc;

#[derive(Default, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Overrides {
    pub instruction: Option<String>,
    pub model: Option<String>,
    pub tools: Option<Vec<String>>,
}

pub(crate) enum Recovery {
    Volume(String, Arc<volume::Volume>),
    Database(String),
}

pub(crate) struct Draft {
    pub source: Option<String>,
    pub attach: bool,
    pub template: Option<String>,
    pub id: Option<String>,
    pub recovery: Option<Recovery>,
    pub opts: Overrides,
    pub allowed: Option<Arc<std::collections::BTreeSet<String>>>,
}

pub(crate) enum BuildError {
    Type(String),
    Reference(&'static str),
    Agent(SporeError),
}

impl From<SporeError> for BuildError {
    fn from(error: SporeError) -> Self {
        Self::Agent(error)
    }
}

impl Registry {
    pub(crate) fn build_agent(
        &self,
        caller: &Access,
        draft: Draft,
        staged: Option<&mut super::store::Store>,
    ) -> Result<(String, Arc<Agent>), BuildError> {
        let Draft {
            source,
            attach,
            template,
            id,
            recovery,
            mut opts,
            allowed,
        } = draft;
        let source = source.as_deref();
        let base = source
            .map(|id| self.authorized(caller, id, "fork"))
            .transpose()?;
        if let Some(template_id) = template {
            let template = self.authorized(caller, &template_id, "view")?;
            self.check_source(&template_id)?;
            let parent = base.as_ref().ok_or_else(access::denied)?;
            let permitted = parent.tools.definitions(caller, &self.tools);
            opts = Overrides {
                instruction: Some(template.instruction.clone()),
                model: Some(template.model.clone()),
                tools: Some(
                    template
                        .tools
                        .definitions(caller, &self.tools)
                        .into_iter()
                        .filter(|(id, _)| !crate::tools::memory::WRITE.contains(id))
                        .filter(|(id, _)| permitted.iter().any(|(name, _)| name == id))
                        .map(|(id, _)| id.to_owned())
                        .collect(),
                ),
            };
        }
        let base = base.as_deref();
        let creator = caller.initiator().to_owned();
        if creator == "anonymous" || (base.is_none() && !caller.is_instance()) {
            return Err(access::denied().into());
        }
        let model = opts
            .model
            .or_else(|| base.map(|a| a.model.clone()))
            .ok_or_else(|| BuildError::Type("expected Agent.builder().setModel(id)".into()))?;
        let mut tools = base
            .map(|a| a.tools.clone())
            .unwrap_or_else(|| Selection::Agent {
                ids: Default::default(),
                executor: caller.clone(),
                hooks: Default::default(),
                approval_tools: Default::default(),
            });
        let Selection::Agent { executor, ids, .. } = &mut tools else {
            unreachable!()
        };
        if base.is_none_or(|a| a.model != model)
            && (!caller.enforce("model", &model, "run")
                || !executor.enforce("model", &model, "run"))
        {
            return Err(access::denied().into());
        }
        let inherited = |id: &str| {
            !crate::tools::memory::WRITE.contains(&id)
                && (attach || !crate::tools::memory::READ.contains(&id))
        };
        if let Some(names) = opts.tools {
            crate::tools::validate_names(&names, |id| llm::function_name(id).is_ok(), "agent")
                .map_err(|_| BuildError::Type("invalid or duplicate tool ID".into()))?;
            let selected = |id: &String| match base {
                Some(agent) => agent.tools.contains(id) && inherited(id),
                None => {
                    (builtin(id).is_some() && !crate::tools::memory::ALL.contains(&id.as_str()))
                        || allowed
                            .as_ref()
                            .is_some_and(|selection| selection.contains(id))
                }
            };
            if !names.iter().all(selected) {
                return Err(access::denied().into());
            }
            let count = names.len();
            *ids = names.into();
            if tools.definitions(caller, &self.tools).len() != count {
                return Err(access::denied().into());
            }
        } else if ids.iter().any(|id| !inherited(id)) {
            *ids = ids.iter().filter(|id| inherited(id)).cloned().collect();
        }
        let context = base.map(|a| a.context).unwrap_or_default();
        let chat = self
            .models
            .get(&model)
            .ok_or_else(|| BuildError::Type("expected a chat model".into()))?;
        let has_tools = matches!(&tools, Selection::Agent { ids, .. } if !ids.is_empty());
        let window =
            AgentConfig::resolve_window(source.unwrap_or("temporary"), context, chat, has_tools)
                .map_err(|e| BuildError::Type(e.to_string()))?;
        let agent = Agent {
            remote: false,
            memory: base
                .filter(|_| attach)
                .map(Agent::fork_memory)
                .unwrap_or_default(),
            artifacts: base.map(|a| a.artifacts.clone()).unwrap_or_default(),
            targets: base.map(|a| a.targets.clone()).unwrap_or_default(),
            input_handler: base.and_then(|a| a.input_handler.clone()),
            authority: base
                .map(|a| a.authority.clone())
                .unwrap_or_else(|| AgentAuthority::Creator(creator.clone())),
            limits: base.map(|a| a.limits).unwrap_or_default(),
            description: base.and_then(|a| a.description.clone()),
            instruction: opts
                .instruction
                .or_else(|| base.map(|a| a.instruction.clone()))
                .unwrap_or_default(),
            model,
            context,
            window,
            concurrency: context.concurrency,
            approval_timeout_ms: base.map_or(AgentConfig::DEFAULT_APPROVAL_TIMEOUT_MS, |a| {
                a.approval_timeout_ms
            }),
            task_hooks: base.map(|a| a.task_hooks.clone()).unwrap_or_default(),
            tools,
        };
        let id = if let Some(target) = recovery {
            let id = id.ok_or_else(|| BuildError::Type("recovery requires setId()".into()))?;
            if !caller.is_instance() {
                return Err(access::denied().into());
            }
            let backend = match target {
                Recovery::Volume(name, volume) => {
                    if !["list", "read", "write"]
                        .iter()
                        .all(|op| caller.enforce("volume", &name, op))
                    {
                        return Err(access::denied().into());
                    }
                    Backend::Volume(volume)
                }
                Recovery::Database(name) => {
                    if !["read", "write", "manage"]
                        .iter()
                        .all(|op| caller.enforce("database", &name, op))
                    {
                        return Err(access::denied().into());
                    }
                    Backend::Database(
                        self.databases
                            .get(&name)
                            .cloned()
                            .ok_or(BuildError::Reference("unknown recovery database"))?,
                    )
                }
            };
            self.recover_builder(agent, caller, id, backend, staged)?
        } else if let Some(stage) = staged {
            let parent = source.filter(|_| attach);
            let store = self.store.borrow();
            stage.wake = store.wake.clone();
            stage.notifications = store.notifications.clone();
            if let Some(parent) = parent
                && let Some(journal) = store.journals.get(parent)
            {
                stage.journals.insert(parent.into(), journal.clone());
            }
            let retention = match &agent.authority {
                AgentAuthority::Configured(name) => store.retention.get(name),
                _ => None,
            };
            let id = self.register_temporary(stage, agent, caller, parent, id)?;
            if let Some(parent) = parent {
                stage.journals.remove(parent);
            }
            if let Some(rule) = retention {
                stage.track_tasks(&id, rule.policy);
            }
            id
        } else {
            self.temporary(agent, caller, source.filter(|_| attach), id)?
        };
        let entry = self.live(&id)?;
        Ok((id, entry))
    }
}
