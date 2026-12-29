use crate::{PreparedRuntime, models::ModelRegistry, tools::Calls};
use agent::{databases::Databases, memory, registry::Registry, tools::Selection};
use tokio::sync::watch;

impl PreparedRuntime {
    pub fn agents(&self) -> &Registry {
        &self.resources.agents
    }

    pub fn replace_system_database(&mut self, database: database::Database) {
        self.resources.agents.system_database = Some(database.into());
    }

    pub fn databases(&self) -> &Databases {
        &self.resources.shared.databases
    }

    pub fn memories(&self) -> Option<&memory::Registry> {
        self.resources.shared.memories.as_deref()
    }

    pub fn models(&self) -> &ModelRegistry {
        &self.resources.shared.models
    }

    pub fn tool_calls(&self, allowed: Selection, stop: &watch::Receiver<bool>) -> Calls {
        self.runtime.tool_calls(allowed, &self.resources, stop)
    }
}

impl crate::Settings {
    pub fn restore_records(&self, registry: &Registry) -> agent::Result<()> {
        registry.restore_records(&|subject| crate::agents::caller(self, &[], subject))
    }
}
