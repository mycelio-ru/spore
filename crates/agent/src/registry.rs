pub mod a2a;
pub mod artifacts;
pub mod builder;
pub mod errors;
pub mod events;
mod extraction;
mod hooks;
mod host;
mod lifecycle;
pub mod limits;
mod model;
mod persistence;
mod prompt;
mod queue;
mod recall;
mod recovery;
pub mod requests;
pub use recovery::{Backend, TaskRetention};
mod runner;
mod settings;
mod startup;
pub mod store;
mod turn;
use crate::tools;
pub use host::{Host, ToolCall};
pub use settings::Settings;
use std::{collections::BTreeMap, sync::Arc};
pub use turn::Turn;

pub struct Builder<'a> {
    pub agents: &'a BTreeMap<String, Settings>,
    pub access: &'a access::AccessManager,
    pub models: BTreeMap<String, Arc<inference::llm::Model>>,
    pub memories: &'a BTreeMap<String, crate::memory::config::Declaration>,
    pub databases: &'a BTreeMap<String, crate::databases::DatabaseConfig>,
    pub tools: tools::Registry,
    pub max_temporary_agents: usize,
}

#[derive(Clone)]
pub struct Agent {
    pub remote: bool,
    pub memory: Arc<[crate::memory::config::Binding]>,
    pub artifacts: Arc<artifacts::Storage>,
    pub input_handler: Option<String>,
    pub targets: std::collections::BTreeSet<String>,
    pub authority: crate::access::AgentAuthority,
    pub limits: crate::limits::Limits,
    pub approval_timeout_ms: u32,
    pub description: Option<String>,
    pub instruction: String,
    pub model: String,
    pub context: crate::window::Settings,
    pub window: crate::window::Window,
    pub concurrency: crate::Concurrency,
    pub tools: tools::Selection,
    pub task_hooks: Arc<[crate::hooks::Hook]>,
}

impl Agent {
    fn fork_memory(&self) -> Arc<[crate::memory::config::Binding]> {
        self.memory
            .iter()
            .map(|binding| binding.inherited())
            .collect()
    }
}

#[derive(Clone, Default)]
pub struct Registry {
    extraction: std::rc::Rc<extraction::Queue>,
    pub remotes: std::rc::Rc<BTreeMap<String, a2a::Remote>>,
    pub store: std::rc::Rc<std::cell::RefCell<store::Store>>,
    pub agents: Arc<BTreeMap<String, Arc<Agent>>>,
    models: Arc<BTreeMap<String, Arc<inference::llm::Model>>>,
    lifecycle: std::rc::Rc<lifecycle::Lifecycle>,
    pub tools: Arc<tools::Registry>,
    pub local_client: std::cell::OnceCell<requests::Client>,
    pub system_database: Option<Arc<database::Database>>,
    pub databases: std::rc::Rc<BTreeMap<String, std::rc::Rc<recovery::Session>>>,
}

#[derive(Clone, Copy)]
pub enum Control {
    Pause,
    Resume,
    Cancel,
}

impl Registry {
    pub async fn control_task(
        &self,
        caller: &crate::access::Access,
        task: &std::rc::Rc<events::RegisteredTask>,
        action: Control,
    ) -> Result<(), crate::registry::errors::AgentError> {
        use events::Command;
        if !task.can_access(caller, "manage") {
            return Err(crate::registry::errors::denied());
        }
        if task.finishing.get() {
            task.wait_terminal().await;
            if !task.can_access(caller, "manage") {
                return Err(crate::registry::errors::denied());
            }
        }
        match action {
            Control::Pause
                if task.starting.get()
                    || (task.status() == crate::Status::Working && !task.parked()) =>
            {
                task.pause_requested.set(true);
                if task.wait().await != crate::Status::Paused {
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

    pub fn persists_records(&self) -> bool {
        self.store.borrow().persistent()
            || (self.system_database.is_some() && !self.agents.is_empty())
    }

    pub fn track_persistent_group(&self, group: &str, id: u64, enabled: bool) {
        let mut store = self.store.borrow_mut();
        if self.system_database.is_some() || store.persistent() || enabled {
            store
                .persistent_groups
                .insert(format!("instance:{id}"), format!("group:{group}"));
        }
    }

    pub fn restore_records(
        &self,
        caller: &dyn Fn(&str) -> Option<access::Access>,
    ) -> crate::Result<()> {
        self.restore_artifacts()?;
        if self.system_database.is_none() {
            self.restore_calls(caller, None)?;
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
    ) -> Result<(), crate::registry::errors::AgentError> {
        let caller = task.caller.get().ok_or_else(events::invalid_state)?;
        let owner = &task.task.owner_id;
        let target = task.executor_id();
        if caller.initiator() != task.task.initiator {
            return Err(crate::registry::errors::denied());
        }
        let allowed = if target == owner {
            caller.agent_action(&agent.authority, target, "run")
        } else {
            self.may_delegate(owner, self.live(owner)?.as_ref(), target, agent, caller)
        };
        allowed
            .then_some(())
            .ok_or_else(crate::registry::errors::denied)
    }

    pub fn delegate(
        &self,
        task: &std::rc::Rc<events::RegisteredTask>,
        owner: &Agent,
        target: &str,
        caller: &crate::access::Access,
    ) -> Result<(), crate::registry::errors::AgentError> {
        let (executor, command) = self.delegation(task, owner, target, caller)?;
        self.finish_delegation(task, &executor, command, None)
    }

    fn delegation(
        &self,
        task: &events::RegisteredTask,
        owner: &Agent,
        target: &str,
        caller: &crate::access::Access,
    ) -> Result<(Arc<Agent>, events::Command), crate::registry::errors::AgentError> {
        let executor = self.live(target)?;
        let id = &task.task.owner_id;
        if caller.initiator() != task.task.initiator
            || self.stage(id) != startup::Stage::Ready
            || !self.may_delegate(id, owner, target, &executor, caller)
        {
            return Err(crate::registry::errors::denied());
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
    ) -> Result<(), crate::registry::errors::AgentError> {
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
}

impl Builder<'_> {
    pub fn build(
        self,
        volumes: &BTreeMap<String, Arc<volume::Volume>>,
        clients: &BTreeMap<String, std::sync::Arc<http::NamedClient>>,
    ) -> crate::Result<Registry> {
        let remotes = a2a::load(&self, clients)?;
        let mut store = store::Store::default();
        let agents = self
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
                        executor: self.access.agent(id),
                        hooks: entry.hooks.clone(),
                        approval_tools: entry.approval_tools.clone(),
                    },
                };
                (id.clone(), Arc::new(agent))
            })
            .collect();
        let registry = Registry {
            extraction: std::rc::Rc::new(extraction::Queue::new(&self)),
            models: Arc::new(self.models),
            remotes: std::rc::Rc::new(remotes),
            agents: Arc::new(agents),
            lifecycle: std::rc::Rc::new(lifecycle::Lifecycle::new(self.max_temporary_agents)),
            store: std::rc::Rc::new(std::cell::RefCell::new(store)),
            tools: Arc::new(self.tools),
            local_client: Default::default(),
            system_database: None,
            databases: std::rc::Rc::new(
                self.databases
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
        for (id, entry) in self.agents {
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
