pub(crate) mod a2a;
pub(crate) mod artifacts;
pub(crate) mod builder;
pub(crate) mod events;
mod extraction;
mod hooks;
mod lifecycle;
mod limits;
mod model;
mod persistence;
mod prompt;
mod queue;
mod recall;
mod recovery;
pub(crate) mod requests;
pub(crate) use recovery::{Backend, TaskRetention};
mod runner;
mod startup;
pub(crate) mod store;
use crate::{
    config::Config,
    instance::{Instance, InstanceGroup, InstanceId},
    tools,
};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone)]
pub(crate) struct Agent {
    pub remote: bool,
    pub memory: Arc<[crate::config::memory::Binding]>,
    pub artifacts: Arc<artifacts::Storage>,
    pub input_handler: Option<String>,
    pub targets: std::collections::BTreeSet<String>,
    pub authority: crate::access::AgentAuthority,
    pub limits: agent::limits::Limits,
    pub approval_timeout_ms: u32,
    pub description: Option<String>,
    pub instruction: String,
    pub model: String,
    pub context: agent::window::Settings,
    pub window: agent::window::Window,
    pub concurrency: agent::Concurrency,
    pub tools: tools::Selection,
    pub task_hooks: Arc<[crate::executor::hooks::Hook]>,
}

impl Agent {
    fn fork_memory(&self) -> Arc<[crate::config::memory::Binding]> {
        self.memory
            .iter()
            .map(|binding| binding.inherited())
            .collect()
    }
}

#[derive(Clone, Default)]
pub(crate) struct Registry {
    extraction: std::rc::Rc<extraction::Queue>,
    pub remotes: std::rc::Rc<BTreeMap<String, a2a::Remote>>,
    pub store: std::rc::Rc<std::cell::RefCell<store::Store>>,
    pub agents: Arc<BTreeMap<String, Arc<Agent>>>,
    models: Arc<BTreeMap<String, Arc<llm::Model>>>,
    lifecycle: std::rc::Rc<lifecycle::Lifecycle>,
    pub tools: Arc<tools::Registry>,
    pub(crate) local_client: std::cell::OnceCell<requests::Client>,
    pub(crate) system_database: Option<Arc<database::Database>>,
    pub(crate) databases: std::rc::Rc<BTreeMap<String, std::rc::Rc<recovery::Session>>>,
}

#[derive(Clone, Copy)]
pub(crate) enum Control {
    Pause,
    Resume,
    Cancel,
}

impl Registry {
    pub(crate) async fn control_task(
        &self,
        caller: &crate::access::Access,
        task: &std::rc::Rc<events::RegisteredTask>,
        action: Control,
    ) -> Result<(), crate::error::SporeError> {
        use events::Command;
        if !task.can_access(caller, "manage") {
            return Err(crate::access::denied());
        }
        if task.finishing.get() {
            task.wait_terminal().await;
            if !task.can_access(caller, "manage") {
                return Err(crate::access::denied());
            }
        }
        match action {
            Control::Pause
                if task.starting.get()
                    || (task.status() == agent::Status::Working && !task.parked()) =>
            {
                task.pause_requested.set(true);
                if task.wait().await != agent::Status::Paused {
                    return Err(events::invalid_state());
                }
            }
            Control::Pause => self.change_phase(task, Command::Pause).await?,
            Control::Resume => self.change_phase(task, Command::Resume).await?,
            Control::Cancel => {
                self.store.borrow().cancel(task.clone());
                task.wait_cancel().await;
                if task.finishing.get() {
                    task.wait_terminal().await;
                    if let Some(events::Outcome::Failed(_, error)) = task.outcome() {
                        return Err(error.clone());
                    }
                }
            }
        }
        Ok(())
    }

    async fn maintain_records(&self, memories: Option<&crate::memory::Registry>) {
        let artifacts = self
            .agents
            .values()
            .any(|a| a.artifacts.policy != artifacts::Retention::default());
        if self.system_database.is_none() && !artifacts && self.store.borrow().retention.is_empty()
        {
            std::future::pending::<()>().await;
        }
        let mut next_cleanup = tokio::time::Instant::now();
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            if let Some(memories) = memories
                && tokio::time::Instant::now() >= next_cleanup
            {
                memories.cleanup().await;
                next_cleanup = tokio::time::Instant::now() + std::time::Duration::from_secs(3600);
            }
            if let Some(db) = self.system_database.as_deref() {
                self.reconcile_failures(db).await;
            }
            self.prune_tasks().await;
            if artifacts {
                self.clean_artifacts(None).await;
            }
        }
    }

    pub(crate) fn persists_records(&self) -> bool {
        self.store.borrow().persistent()
            || (self.system_database.is_some() && !self.agents.is_empty())
    }

    pub(crate) fn track_persistent_group(&self, group: &InstanceGroup, id: InstanceId) {
        let mut store = self.store.borrow_mut();
        if group.scale.max == 1
            && (self.system_database.is_some()
                || store.persistent()
                || group.js.enabled(crate::module::Capability::Agent))
        {
            store
                .persistent_groups
                .insert(format!("instance:{}", id.0), format!("group:{}", group.id));
        }
    }

    pub(crate) fn restore_records(
        &self,
        config: &Config,
        initial: &[Instance],
    ) -> anyhow::Result<()> {
        for instance in initial {
            self.track_persistent_group(&config.groups[&instance.group_id], instance.id);
        }
        self.restore_artifacts()?;
        if self.system_database.is_none() {
            self.restore_calls(config, initial, None)?;
        }
        Ok(())
    }

    fn may_delegate(
        &self,
        id: &str,
        owner: &Agent,
        target: &str,
        executor: &Agent,
        caller: &crate::access::Access,
    ) -> bool {
        caller.agent_action(&owner.authority, id, "delegate")
            && self.allows_target(id, owner, target, caller.initiator())
            && caller.agent_action(&executor.authority, target, "run")
    }

    fn check_run(
        &self,
        task: &events::RegisteredTask,
        agent: &Agent,
    ) -> Result<(), crate::error::SporeError> {
        let caller = task.caller.get().ok_or_else(events::invalid_state)?;
        let owner = &task.task.owner_id;
        let target = task.executor_id();
        if caller.initiator() != task.task.initiator {
            return Err(crate::access::denied());
        }
        let allowed = if target == owner {
            caller.agent_action(&agent.authority, target, "run")
        } else {
            self.may_delegate(owner, self.live(owner)?.as_ref(), target, agent, caller)
        };
        allowed.then_some(()).ok_or_else(crate::access::denied)
    }

    pub fn delegate(
        &self,
        task: &std::rc::Rc<events::RegisteredTask>,
        owner: &Agent,
        target: &str,
        caller: &crate::access::Access,
    ) -> Result<(), crate::error::SporeError> {
        let (executor, command) = self.delegation(task, owner, target, caller)?;
        self.finish_delegation(task, &executor, command, None)
    }

    fn delegation(
        &self,
        task: &events::RegisteredTask,
        owner: &Agent,
        target: &str,
        caller: &crate::access::Access,
    ) -> Result<(Arc<Agent>, events::Command), crate::error::SporeError> {
        let executor = self.live(target)?;
        let id = &task.task.owner_id;
        if caller.initiator() != task.task.initiator
            || self.stage(id) != startup::Stage::Ready
            || !self.may_delegate(id, owner, target, &executor, caller)
        {
            return Err(crate::access::denied());
        }
        if self.remotes.contains_key(target) {
            task.check_recipient(target)?;
        }
        let access = owner.tools.access(caller);
        let command = events::Command::Delegate(
            target.into(),
            executor.limits,
            access,
            caller.clone(),
            (self.store.borrow().journals.contains_key(id) && !self.agents.contains_key(target))
                .then(|| recovery::Fork::capture(owner, &executor)),
        );
        Ok((executor, command))
    }

    fn finish_delegation(
        &self,
        task: &std::rc::Rc<events::RegisteredTask>,
        executor: &Agent,
        command: events::Command,
        reserved_at: Option<u64>,
    ) -> Result<(), crate::error::SporeError> {
        let store = self.store.borrow();
        store.transition_at(task, command, reserved_at)?;
        if task.outcome().is_none() {
            task.bind_transitions(
                executor,
                task.execution_caller().expect("delegation access"),
                &store.notifications,
            );
        }
        Ok(())
    }

    pub fn new(
        config: &Config,
        volumes: &crate::Volumes,
        clients: &BTreeMap<String, std::sync::Arc<spore_http::NamedClient>>,
    ) -> anyhow::Result<Self> {
        let remotes = a2a::load(config, clients)?;
        let mut store = store::Store::default();
        let agents = config
            .agents
            .iter()
            .map(|(id, entry)| {
                let mut storage = artifacts::Storage::new(
                    entry
                        .artifact_volume
                        .as_ref()
                        .map(|name| volumes[name].clone()),
                    entry.retention,
                );
                storage.volume_id.clone_from(&entry.artifact_volume);
                if entry.persist_artifacts {
                    store.catalogs.insert(id.clone(), storage.catalog(id));
                }
                let agent = Agent {
                    remote: remotes.contains_key(id),
                    memory: entry.memory.clone(),
                    artifacts: Arc::new(storage),
                    targets: entry.agents.clone(),
                    input_handler: entry.input_handler.clone(),
                    authority: crate::access::AgentAuthority::Configured(id.clone()),
                    limits: entry.limits,
                    approval_timeout_ms: entry.approval_timeout_ms,
                    description: entry.description.clone(),
                    instruction: entry.instruction.clone(),
                    model: entry.model.clone(),
                    context: entry.context,
                    window: entry.window,
                    concurrency: entry.concurrency,
                    task_hooks: entry.task_hooks.clone(),
                    tools: tools::Selection::Agent {
                        ids: entry.tools.clone().unwrap_or_default().into(),
                        executor: config.access.agent(id),
                        hooks: entry.hooks.clone(),
                        approval_tools: entry.approval_tools.clone(),
                    },
                };
                (id.clone(), Arc::new(agent))
            })
            .collect();
        let registry = Self {
            extraction: std::rc::Rc::new(extraction::Queue::new(config)),
            models: Arc::new(
                config
                    .models
                    .iter()
                    .filter_map(|(id, model)| match model {
                        crate::config::ModelConfig::OpenAiChat(model) => {
                            Some((id.clone(), model.clone()))
                        }
                        _ => None,
                    })
                    .collect(),
            ),
            remotes: std::rc::Rc::new(remotes),
            agents: Arc::new(agents),
            lifecycle: std::rc::Rc::new(lifecycle::Lifecycle::new(config.max_temporary_agents)),
            store: std::rc::Rc::new(std::cell::RefCell::new(store)),
            tools: config.tools.clone(),
            local_client: Default::default(),
            system_database: None,
            databases: std::rc::Rc::new(
                config
                    .databases
                    .iter()
                    .map(|(name, cfg)| {
                        (
                            name.clone(),
                            std::rc::Rc::new(recovery::Session::new(name, cfg)),
                        )
                    })
                    .collect(),
            ),
        };
        for (id, entry) in &config.agents {
            let backend = entry
                .recovery_volume
                .as_ref()
                .map(|name| Backend::Volume(volumes[name].clone()))
                .or_else(|| {
                    entry
                        .recovery_database
                        .as_ref()
                        .map(|name| Backend::Database(registry.databases[name].clone()))
                });
            if let Some(backend) = backend {
                let journal = recovery::Journal::new(id, &registry.agents[id], backend, &registry);
                registry
                    .store
                    .borrow_mut()
                    .journals
                    .insert(id.clone(), journal);
            }
            registry
                .store
                .borrow_mut()
                .track_tasks(id, entry.task_retention);
        }
        Ok(registry)
    }
}

#[cfg(test)]
mod tests;
