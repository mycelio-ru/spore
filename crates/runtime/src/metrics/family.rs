use crate::Result;
use prometheus::{
    Counter, Gauge, Histogram, HistogramOpts, IntCounter, IntGauge, Opts,
    core::{AtomicI64, AtomicU64, Collector, Desc, GenericCounter, GenericGauge, Metric},
    proto::{Metric as Sample, MetricFamily, MetricType},
};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Counter,
    SignedCounter,
    IntCounter,
    Gauge,
    IntGauge,
    UnsignedGauge,
    Histogram,
}

impl Kind {
    pub fn metric_type(self) -> MetricType {
        match self {
            Self::Counter | Self::SignedCounter | Self::IntCounter => MetricType::COUNTER,
            Self::Gauge | Self::IntGauge | Self::UnsignedGauge => MetricType::GAUGE,
            Self::Histogram => MetricType::HISTOGRAM,
        }
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct Definition {
    pub name: String,
    pub kind: Kind,
    pub help: String,
    pub labels: Vec<String>,
    pub constants: BTreeMap<String, String>,
    pub buckets: Vec<f64>,
}

impl Definition {
    pub fn compatible(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.help == other.help
            && self.labels == other.labels
            && self.constants.keys().eq(other.constants.keys())
            && self.buckets == other.buckets
    }
}

#[derive(Clone)]
pub(crate) enum Series {
    Counter(Counter),
    SignedCounter(GenericCounter<AtomicI64>),
    IntCounter(IntCounter),
    Gauge(Gauge),
    IntGauge(IntGauge),
    UnsignedGauge(GenericGauge<AtomicU64>),
    Histogram(Histogram),
}

#[derive(Clone, Copy)]
pub(crate) enum Integer {
    Signed(i64),
    Unsigned(u64),
}

impl Series {
    pub fn integer(&self) -> Option<Integer> {
        match self {
            Self::IntCounter(metric) => Some(Integer::Unsigned(metric.get())),
            Self::SignedCounter(metric) => Some(Integer::Signed(metric.get())),
            Self::IntGauge(metric) => Some(Integer::Signed(metric.get())),
            Self::UnsignedGauge(metric) => Some(Integer::Unsigned(metric.get())),
            _ => None,
        }
    }

    pub fn sample(&self) -> Sample {
        match self {
            Self::Counter(metric) => metric.metric(),
            Self::SignedCounter(metric) => metric.metric(),
            Self::IntCounter(metric) => metric.metric(),
            Self::Gauge(metric) => metric.metric(),
            Self::IntGauge(metric) => metric.metric(),
            Self::UnsignedGauge(metric) => metric.metric(),
            Self::Histogram(metric) => metric.metric(),
        }
    }
}

pub(crate) struct Family {
    pub definition: Definition,
    pub desc: Desc,
    // rust-prometheus 0.14 hashes concatenated vector values: ["ab","c"] and
    // ["a","bc"] alias. Keep complete tuples as keys and expose native scalars.
    series: Mutex<BTreeMap<Vec<String>, Arc<Series>>>,
}

#[derive(Clone)]
pub(crate) struct Stored(pub Arc<Family>);

impl Family {
    pub fn new(definition: Definition) -> Result<Self> {
        for label in definition.labels.iter().chain(definition.constants.keys()) {
            if label.starts_with("__") {
                return Err(crate::Error::ReservedVariable(format!(
                    "reserved label '{label}'"
                )));
            }
            if !(definition.kind != Kind::Histogram || label != "le") {
                return Err(crate::Error::HistogramLabel);
            }
        }
        if !(definition
            .labels
            .iter()
            .all(|l| !definition.constants.contains_key(l)))
        {
            return Err(crate::Error::VariableOverlap);
        };
        let desc = Desc::new(
            definition.name.clone(),
            definition.help.clone(),
            definition.labels.clone(),
            definition.constants.clone().into_iter().collect(),
        )?;
        let family = Self {
            definition,
            desc,
            series: Mutex::default(),
        };
        if family.definition.labels.is_empty() {
            family.child(&[])?;
        }
        Ok(family)
    }

    pub fn child(&self, values: &[String]) -> Result<Arc<Series>> {
        let definition = &self.definition;
        if values.len() != definition.labels.len() {
            return Err(crate::Error::LabelCount);
        }
        let mut series = self.series.lock().unwrap();
        if let Some(child) = series.get(values) {
            return Ok(child.clone());
        }
        let labels: HashMap<_, _> = definition
            .constants
            .iter()
            .chain(definition.labels.iter().zip(values))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let opts = Opts::new(&definition.name, &definition.help).const_labels(labels);
        let child = match definition.kind {
            Kind::Counter => Series::Counter(Counter::with_opts(opts)?),
            Kind::SignedCounter => Series::SignedCounter(GenericCounter::with_opts(opts)?),
            Kind::IntCounter => Series::IntCounter(IntCounter::with_opts(opts)?),
            Kind::Gauge => Series::Gauge(Gauge::with_opts(opts)?),
            Kind::IntGauge => Series::IntGauge(IntGauge::with_opts(opts)?),
            Kind::UnsignedGauge => Series::UnsignedGauge(GenericGauge::with_opts(opts)?),
            Kind::Histogram => Series::Histogram(Histogram::with_opts(HistogramOpts {
                common_opts: opts,
                buckets: definition.buckets.clone(),
            })?),
        };
        let child = Arc::new(child);
        series.insert(values.to_vec(), child.clone());
        Ok(child)
    }

    pub fn remove(&self, values: &[String]) -> Result<()> {
        if self.series.lock().unwrap().remove(values).is_none() {
            return Err(crate::Error::MissingSeries);
        }
        Ok(())
    }

    pub fn reset(&self) {
        self.series.lock().unwrap().clear();
    }

    pub fn samples(&self) -> Vec<(Sample, Option<Integer>)> {
        self.series
            .lock()
            .unwrap()
            .values()
            .map(|series| (series.sample(), series.integer()))
            .collect()
    }
}

impl Collector for Stored {
    fn desc(&self) -> Vec<&Desc> {
        vec![&self.0.desc]
    }
    fn collect(&self) -> Vec<MetricFamily> {
        let definition = &self.0.definition;
        let mut family = MetricFamily::new();
        family.set_name(definition.name.clone());
        family.set_help(definition.help.clone());
        family.set_field_type(definition.kind.metric_type());
        for series in self.0.series.lock().unwrap().values() {
            family.mut_metric().push(series.sample());
        }
        vec![family]
    }
}

pub(crate) struct Snapshot {
    pub name: String,
    pub help: String,
    pub kind: MetricType,
    pub samples: Vec<(Sample, Option<Integer>)>,
}

impl Snapshot {
    pub fn new(def: &Definition) -> Self {
        Self {
            name: def.name.clone(),
            help: def.help.clone(),
            kind: def.kind.metric_type(),
            samples: Vec::new(),
        }
    }

    pub fn into_proto(self) -> MetricFamily {
        let mut family = MetricFamily::new();
        family.set_name(self.name);
        family.set_help(self.help);
        family.set_field_type(self.kind);
        family.set_metric(self.samples.into_iter().map(|(sample, _)| sample).collect());
        family
    }

    pub fn from_native(family: MetricFamily) -> Self {
        Self {
            name: family.name().into(),
            help: family.help().into(),
            kind: family.get_field_type(),
            samples: family
                .get_metric()
                .iter()
                .cloned()
                .map(|m| (m, None))
                .collect(),
        }
    }
}

impl Family {
    pub fn snapshot(&self) -> Snapshot {
        let mut result = Snapshot::new(&self.definition);
        result.samples = self.samples();
        result
    }
}
