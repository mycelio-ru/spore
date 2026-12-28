pub(crate) mod callback;
pub(crate) mod entities;
pub(crate) mod family;
#[cfg(feature = "metrics-push")]
pub(crate) mod push;
pub mod wire;
use anyhow::{Context, Result, ensure};
use family::{Definition, Family, Stored};
use prometheus::{
    IntGauge, Registry,
    core::{Collector, Desc},
    proto::MetricFamily,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

#[derive(Default, Deserialize)]
pub(crate) struct SystemConfig {
    #[serde(default)]
    pub metrics: ExportConfig,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExportConfig {
    pub enabled: bool,
    pub listen: SocketAddr,
    pub path: String,
    pub collect_timeout_ms: u64,
    process: bool,
    push: Option<PushConfig>,
    prefix: Option<String>,
    const_labels: HashMap<String, String>,
}

impl Default for ExportConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            listen: ([127, 0, 0, 1], 9091).into(),
            path: "/metrics".into(),
            collect_timeout_ms: 2000,
            process: false,
            push: None,
            prefix: None,
            const_labels: HashMap::new(),
        }
    }
}

impl ExportConfig {
    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.collect_timeout_ms)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(not(feature = "metrics-push"), allow(dead_code))]
pub(crate) struct PushConfig {
    url: String,
    username: Option<String>,
    password_env: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NamedRegistry {
    id: String,
    prefix: Option<String>,
    #[serde(default)]
    const_labels: HashMap<String, String>,
    #[serde(default = "export_by_default")]
    export: bool,
}

fn export_by_default() -> bool {
    true
}

#[derive(Default)]
struct Registrations {
    native: BTreeSet<String>,
    callbacks: BTreeMap<u64, Arc<callback::Registration>>,
    applications: BTreeMap<String, Vec<Stored>>,
}

struct Registries {
    native: Registry,
    application: Registry,
}

pub struct MetricRegistry {
    registrations: Mutex<Registrations>,
    registries: OnceLock<Registries>,
    prefix: Option<String>,
    labels: HashMap<String, String>,
    export: bool,
}

impl MetricRegistry {
    pub(crate) fn new(
        prefix: Option<String>,
        labels: HashMap<String, String>,
        export: bool,
    ) -> Result<Self> {
        Desc::new(
            prefix.as_deref().unwrap_or("spore").to_owned(),
            "Registry options".into(),
            Vec::new(),
            labels.clone(),
        )?;
        ensure!(
            !labels.keys().any(|name| name.starts_with("__")),
            "reserved registry label"
        );
        Ok(Self {
            registrations: Mutex::default(),
            registries: OnceLock::new(),
            prefix,
            labels,
            export,
        })
    }

    pub fn register(&self, collector: Box<dyn Collector>) -> Result<()> {
        for desc in collector.desc() {
            for label in desc
                .variable_labels
                .iter()
                .map(String::as_str)
                .chain(desc.const_label_pairs.iter().map(|label| label.name()))
            {
                ensure!(
                    !self.labels.contains_key(label),
                    "registry label '{label}' conflicts with family '{}'",
                    desc.fq_name
                );
            }
        }
        let names: Vec<_> = collector.desc().iter().map(|d| d.fq_name.clone()).collect();
        let mut registrations = self.registrations.lock().unwrap();
        ensure!(
            names
                .iter()
                .all(|n| !registrations.applications.contains_key(n)
                    && !registrations
                        .callbacks
                        .values()
                        .any(|c| c.descriptors.iter().any(|d| d.fq_name == *n))),
            "native metric conflicts with application family"
        );
        self.registries().native.register(collector)?;
        registrations.native.extend(names);
        Ok(())
    }

    pub(crate) fn define(&self, definition: Definition) -> Result<Stored> {
        let mut entries = self.registrations.lock().unwrap();
        if let Some(existing) = entries
            .applications
            .get(&definition.name)
            .and_then(|families| families.iter().find(|f| f.0.definition == definition))
        {
            return Ok(existing.clone());
        }
        let family = Stored(Arc::new(Family::new(definition)?));
        self.insert_application(&mut entries, &family)?;
        Ok(family)
    }

    pub(crate) fn register_application(&self, family: &Stored) -> Result<()> {
        self.insert_application(&mut self.registrations.lock().unwrap(), family)
    }

    fn insert_application(&self, entries: &mut Registrations, family: &Stored) -> Result<()> {
        let d = &family.0.definition;
        ensure!(
            !d.name.starts_with("spore_") && !entries.native.contains(&d.name),
            "native metric '{}' is read-only",
            d.name
        );
        ensure!(
            d.labels
                .iter()
                .chain(d.constants.keys())
                .all(|n| !self.labels.contains_key(n)),
            "registry and family have overlapping labels"
        );
        ensure!(
            d.kind != family::Kind::Histogram || !self.labels.contains_key("le"),
            "reserved histogram label 'le'"
        );
        if let Some(current) = entries.applications.get(&d.name).and_then(|f| f.first()) {
            ensure!(
                current.0.definition.compatible(d),
                "incompatible definition of '{}'",
                d.name
            );
        }
        for desc in entries.callbacks.values().flat_map(|cb| &cb.descriptors) {
            callback::compatible(desc, family.desc()[0])?;
        }
        self.registries()
            .application
            .register(Box::new(family.clone()))?;
        entries
            .applications
            .entry(d.name.clone())
            .or_default()
            .push(family.clone());
        Ok(())
    }

    pub(crate) fn unregister_application(&self, family: &Stored) -> Result<()> {
        let name = &family.0.definition.name;
        let mut entries = self.registrations.lock().unwrap();
        let families = entries
            .applications
            .get_mut(name)
            .context("collector is not registered here")?;
        let index = families
            .iter()
            .position(|f| Arc::ptr_eq(&f.0, &family.0))
            .context("collector is not registered here")?;
        self.registries()
            .application
            .unregister(Box::new(family.clone()))?;
        families.swap_remove(index);
        if families.is_empty() {
            entries.applications.remove(name);
        }
        Ok(())
    }

    /// Take JS snapshots with exact application integers; the Prometheus wire
    /// representation of counter and gauge samples always uses doubles.
    pub(crate) fn snapshots(&self) -> Vec<family::Snapshot> {
        let entries = self.registrations.lock().unwrap();
        let full_name = |name: &str| match &self.prefix {
            Some(p) => format!("{p}_{name}"),
            None => name.to_owned(),
        };
        let mut result = BTreeMap::new();
        for (name, families) in &entries.applications {
            let name = full_name(name);
            let mut snapshot = family::Snapshot::new(&families[0].0.definition);
            snapshot.name = name.clone();
            for f in families {
                for (mut sample, integer) in f.0.samples() {
                    for (k, v) in &self.labels {
                        let mut label = prometheus::proto::LabelPair::new();
                        label.set_name(k.clone());
                        label.set_value(v.clone());
                        sample.label.push(label);
                    }
                    snapshot.samples.push((sample, integer));
                }
            }
            result.insert(name, snapshot);
        }
        drop(entries);
        for family in self.registries().native.gather() {
            result.insert(family.name().into(), family::Snapshot::from_native(family));
        }
        result
            .into_values()
            .filter(|s| !s.samples.is_empty())
            .collect()
    }

    pub fn gather(&self) -> Vec<MetricFamily> {
        let registries = self.registries();
        let mut families = registries.native.gather();
        let application = registries.application.gather();
        if !application.is_empty() {
            families.extend(application);
            families.sort_unstable_by(|a, b| a.name().cmp(b.name()));
        }
        families
    }

    fn registries(&self) -> &Registries {
        self.registries.get_or_init(|| {
            let create = || {
                Registry::new_custom(self.prefix.clone(), Some(self.labels.clone()))
                    .expect("validated registry prefix")
            };
            let native = create();
            let errors = IntGauge::new(
                "spore_scrape_collector_errors",
                "JS collectors omitted from this scrape.",
            )
            .expect("valid built-in descriptor");
            native.register(Box::new(errors)).expect("new registry");
            Registries {
                native,
                application: create(),
            }
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Entity {
    Database,
    Instance,
    Channel,
    Model,
    Volume,
    Module,
}

impl Entity {
    fn groups(self) -> (&'static [&'static str], &'static [&'static str]) {
        match self {
            Self::Database => (&["open", "requests"], &["statements"]),
            Self::Instance => (&["lifecycle", "restarts"], &["duration", "hooks"]),
            Self::Channel => (&["buffer", "traffic", "pending"], &["wait", "residence"]),
            Self::Model => (&["inference"], &["queue"]),
            Self::Volume => (&["io"], &["timing"]),
            Self::Module => (&["parse"], &["timing", "contexts"]),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    registry: Option<String>,
    collect: Option<Vec<String>>,
}

pub type Destinations = BTreeMap<String, BTreeSet<String>>;

pub struct MetricCatalog {
    pub http: ExportConfig,
    #[cfg(feature = "metrics-push")]
    pub(crate) gateway: Option<Arc<push::Gateway>>,
    scopes: BTreeMap<String, Arc<MetricRegistry>>,
    pub(crate) models: BTreeMap<String, Arc<entities::ModelMetrics>>,
    pub(crate) volumes: BTreeMap<String, volume::metrics::Metrics>,
    pub(crate) modules: BTreeMap<String, entities::ModuleMetrics>,
    pub(crate) channels: BTreeMap<String, channel::metrics::Metrics>,
    pub(crate) databases: BTreeMap<String, Arc<entities::DatabaseMetrics>>,
    pub(crate) instances: BTreeMap<String, entities::InstanceMetrics>,
    entities: BTreeMap<Entity, BTreeMap<String, Destinations>>,
}

impl MetricCatalog {
    pub(crate) fn new(http: ExportConfig, declarations: Option<toml::Value>) -> Result<Self> {
        ensure!(
            http.path.starts_with('/')
                && !http.path.contains(['?', '#'])
                && http.path.bytes().all(|b| b.is_ascii_graphic()),
            "system.metrics.path must be an absolute HTTP path without query or fragment"
        );
        ensure!(
            http.collect_timeout_ms > 0,
            "system.metrics.collect_timeout_ms must be positive"
        );
        #[cfg(feature = "metrics-push")]
        let gateway = http
            .push
            .as_ref()
            .map(push::Gateway::open)
            .transpose()?
            .map(Arc::new);
        #[cfg(not(feature = "metrics-push"))]
        ensure!(
            http.push.is_none(),
            "system.metrics.push requires the metrics-push feature"
        );
        let system = MetricRegistry::new(http.prefix.clone(), http.const_labels.clone(), true)
            .context("system.metrics")?;
        if http.enabled || http.process {
            system.registries();
        }
        if http.process {
            #[cfg(all(feature = "process", target_os = "linux"))]
            system.register(Box::new(
                prometheus::process_collector::ProcessCollector::for_self(),
            ))?;
            #[cfg(not(all(feature = "process", target_os = "linux")))]
            anyhow::bail!("system.metrics.process requires Linux and the process feature");
        }
        let mut scopes = BTreeMap::from([("system".into(), Arc::new(system))]);
        if let Some(value) = declarations {
            let entries = value.as_array().context(
                "use [system.metrics] for the exporter or [[metrics]] for a named registry",
            )?;
            for entry in entries {
                let named: NamedRegistry = entry.clone().try_into().context("[[metrics]]")?;
                let id = named.id;
                ensure!(
                    !id.trim().is_empty() && id != "system",
                    "invalid or reserved metrics registry id '{id}'"
                );
                ensure!(
                    !scopes.contains_key(&id),
                    "duplicate metrics registry '{id}'"
                );
                let scope = MetricRegistry::new(named.prefix, named.const_labels, named.export)
                    .with_context(|| format!("metrics registry '{id}'"))?;
                scopes.insert(id, Arc::new(scope));
            }
        }
        Ok(Self {
            #[cfg(feature = "metrics-push")]
            gateway,
            http,
            scopes,
            entities: BTreeMap::new(),
            models: BTreeMap::new(),
            volumes: BTreeMap::new(),
            modules: BTreeMap::new(),
            channels: BTreeMap::new(),
            databases: BTreeMap::new(),
            instances: BTreeMap::new(),
        })
    }

    pub fn get(&self, id: &str) -> Option<&MetricRegistry> {
        self.scopes.get(id).map(Arc::as_ref)
    }

    #[cfg(feature = "metrics-push")]
    pub(crate) fn id_of(&self, registry: &Arc<MetricRegistry>) -> Option<&str> {
        self.scopes
            .iter()
            .find(|(_, r)| Arc::ptr_eq(r, registry))
            .map(|(id, _)| id.as_str())
    }

    pub(crate) fn handle(&self, id: &str) -> Option<Arc<MetricRegistry>> {
        self.scopes.get(id).cloned()
    }

    pub fn exported(&self, id: &str) -> Option<&MetricRegistry> {
        self.scopes
            .get(id)
            .filter(|scope| scope.export)
            .map(Arc::as_ref)
    }

    pub fn bindings(&self, kind: Entity, id: &str) -> Option<&Destinations> {
        self.entities.get(&kind)?.get(id)
    }

    pub(crate) fn bind(
        &mut self,
        kind: Entity,
        id: &str,
        mut bindings: Vec<Binding>,
    ) -> Result<()> {
        if bindings.is_empty() {
            if !self.http.enabled {
                return Ok(());
            }
            bindings.push(Binding::default());
        }
        let (defaults, extra) = kind.groups();
        let mut destinations = BTreeMap::new();
        for binding in bindings {
            let registry = binding.registry.unwrap_or_else(|| "system".into());
            self.get(&registry)
                .with_context(|| format!("{kind:?} '{id}'.metrics: unknown registry '{registry}'"))?
                .registries();
            ensure!(
                !destinations.contains_key(&registry),
                "{kind:?} '{id}'.metrics: duplicate registry '{registry}'"
            );
            let requested = binding
                .collect
                .unwrap_or_else(|| defaults.iter().map(|s| (*s).into()).collect());
            let mut selected = BTreeSet::new();
            for group in requested {
                ensure!(
                    defaults.contains(&group.as_str()) || extra.contains(&group.as_str()),
                    "{kind:?} '{id}'.metrics: unknown collect group '{group}'"
                );
                ensure!(
                    !selected.contains(&group),
                    "{kind:?} '{id}'.metrics: duplicate collect group '{group}'"
                );
                selected.insert(group);
            }
            destinations.insert(registry, selected);
        }
        self.bind_instruments(kind, id, &destinations)?;
        self.entities
            .entry(kind)
            .or_default()
            .insert(id.into(), destinations);
        Ok(())
    }
}

#[cfg(test)]
impl Default for MetricCatalog {
    fn default() -> Self {
        Self::new(ExportConfig::default(), None).expect("default metrics configuration")
    }
}
