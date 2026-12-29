use super::*;

use family::Snapshot;
use futures_util::{StreamExt, stream::FuturesUnordered};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::{
    sync::{mpsc, oneshot},
    time::{Instant, timeout_at},
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Request {
    pub id: u64,
    pub deadline: Instant,
    pub reply: oneshot::Sender<Result<Vec<Snapshot>>>,
}

pub(crate) struct Callback {
    pub id: u64,
    pub descriptors: Vec<Desc>,
    sender: mpsc::Sender<Request>,
}

impl Callback {
    pub fn new(descriptors: Vec<Desc>, sender: mpsc::Sender<Request>) -> Result<Self> {
        if descriptors.is_empty() {
            return Err(crate::Error::Descriptors);
        }
        let mut ids = BTreeSet::new();
        let mut dimensions = HashMap::new();
        for d in &descriptors {
            if !ids.insert(d.id) {
                return Err(crate::Error::DuplicateDescriptor(format!(
                    "duplicate descriptor '{}'",
                    d.fq_name
                )));
            }
            if !(dimensions
                .insert(&d.fq_name, d.dim_hash)
                .is_none_or(|old| old == d.dim_hash))
            {
                return Err(crate::Error::InconsistentDescriptor(format!(
                    "inconsistent descriptors for '{}'",
                    d.fq_name
                )));
            };
        }
        Ok(Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            descriptors,
            sender,
        })
    }

    async fn request(&self, deadline: Instant) -> Result<Vec<Snapshot>> {
        let (reply, received) = oneshot::channel();
        timeout_at(deadline, async {
            self.sender
                .send(Request {
                    id: self.id,
                    deadline,
                    reply,
                })
                .await
                .map_err(|_| crate::Error::CollectorStopped)?;
            received
                .await
                .map_err(|source| crate::Error::CollectorLost(Box::new(source)))?
        })
        .await
        .map_err(|source| crate::Error::CollectorTimeout(Box::new(source)))?
    }
}

pub(super) struct Registration(Arc<Callback>);

impl std::ops::Deref for Registration {
    type Target = Callback;
    fn deref(&self) -> &Callback {
        &self.0
    }
}

impl MetricRegistry {
    pub(crate) fn attach(&self, cb: Arc<Callback>) -> Result<()> {
        let mut entries = self.registrations.lock().unwrap();
        for d in &cb.descriptors {
            if !(!d.fq_name.starts_with("spore_") && !entries.native.contains(&d.fq_name)) {
                return Err(crate::Error::ReadOnly(format!(
                    "native metric '{}' is read-only",
                    d.fq_name
                )));
            }
            for label in d
                .variable_labels
                .iter()
                .map(String::as_str)
                .chain(d.const_label_pairs.iter().map(|p| p.name()))
            {
                if self.labels.contains_key(label) {
                    return Err(crate::Error::RegistryConflict(format!(
                        "registry label '{label}' conflicts with '{}'",
                        d.fq_name
                    )));
                }
            }
            for existing in entries
                .callbacks
                .values()
                .flat_map(|cb| &cb.descriptors)
                .chain(
                    entries
                        .applications
                        .get(&d.fq_name)
                        .into_iter()
                        .flatten()
                        .flat_map(|f| f.desc()),
                )
            {
                compatible(existing, d)?;
            }
        }
        entries.callbacks.insert(cb.id, Arc::new(Registration(cb)));
        Ok(())
    }

    pub(crate) fn detach(&self, id: u64) -> Result<()> {
        self.registrations
            .lock()
            .unwrap()
            .callbacks
            .remove(&id)
            .ok_or(crate::Error::NotRegistered)?;
        Ok(())
    }

    pub(crate) fn contains_any(&self, active: &[u64]) -> bool {
        let entries = self.registrations.lock().unwrap();
        active.iter().any(|id| entries.callbacks.contains_key(id))
    }

    pub(crate) async fn collect_snapshots(
        &self,
        timeout: Duration,
    ) -> (Vec<Snapshot>, Vec<String>) {
        let deadline = Instant::now() + timeout;
        let callbacks: Vec<_> = self
            .registrations
            .lock()
            .unwrap()
            .callbacks
            .values()
            .cloned()
            .collect();
        let mut pending = FuturesUnordered::new();
        for cb in callbacks {
            pending.push(async move {
                let result = cb.request(deadline).await;
                (cb, result)
            });
        }
        let mut families: BTreeMap<_, _> = self
            .snapshots()
            .into_iter()
            .map(|f| (f.name.clone(), f))
            .collect();
        let mut errors = Vec::new();
        while let Some((cb, result)) = pending.next().await {
            let result = result.and_then(|batch| {
                if !(self
                    .registrations
                    .lock()
                    .unwrap()
                    .callbacks
                    .get(&cb.id)
                    .is_some_and(|active| Arc::ptr_eq(active, &cb)))
                {
                    return Err(crate::Error::Unregistered);
                };
                self.merge_batch(&mut families, batch)
            });
            if let Err(e) = result {
                errors.push(format!("{}: {e}", cb.descriptors[0].fq_name));
            }
        }
        if !errors.is_empty() {
            let name = match &self.prefix {
                Some(p) => format!("{p}_spore_scrape_collector_errors"),
                None => "spore_scrape_collector_errors".into(),
            };
            if let Some(f) = families.get_mut(&name) {
                f.samples[0]
                    .0
                    .gauge
                    .mut_or_insert_default()
                    .set_value(errors.len() as f64);
            }
        }
        (families.into_values().collect(), errors)
    }

    pub(crate) fn merge_batch(
        &self,
        families: &mut BTreeMap<String, Snapshot>,
        mut batch: Vec<Snapshot>,
    ) -> Result<()> {
        for f in &mut batch {
            if let Some(prefix) = &self.prefix {
                f.name = format!("{prefix}_{}", f.name);
            }
            if let Some(prev) = families.get(&f.name) {
                if !(prev.kind == f.kind && prev.help == f.help) {
                    return Err(crate::Error::InconsistentFamily(format!(
                        "inconsistent family '{}'",
                        f.name
                    )));
                }
            }
            let reserved = match f.kind {
                prometheus::proto::MetricType::HISTOGRAM => Some("le"),
                prometheus::proto::MetricType::SUMMARY => Some("quantile"),
                _ => None,
            };
            if reserved.is_some_and(|l| self.labels.contains_key(l)) {
                return Err(crate::Error::ReservedLabel);
            }
            for (sample, _) in &mut f.samples {
                for (k, v) in &self.labels {
                    if sample.label.iter().any(|label| label.name() == k) {
                        return Err(crate::Error::LabelOverlap);
                    }
                    let mut pair = prometheus::proto::LabelPair::new();
                    pair.set_name(k.clone());
                    pair.set_value(v.clone());
                    sample.label.push(pair);
                }
                sample.label.sort_by(|a, b| a.name().cmp(b.name()));
            }
        }
        for mut f in batch {
            if f.samples.is_empty() {
                continue;
            }
            if let Some(prev) = families.get_mut(&f.name) {
                prev.samples.append(&mut f.samples);
            } else {
                families.insert(f.name.clone(), f);
            }
        }
        Ok(())
    }

    pub(crate) async fn complete(&self, timeout: Duration) -> Result<Vec<Snapshot>> {
        let (families, errors) = self.collect_snapshots(timeout).await;
        if !errors.is_empty() {
            return Err(crate::Error::MetricLabel(errors.join(", ")));
        }
        Ok(families)
    }

    pub async fn scrape(&self, timeout: Duration) -> Vec<MetricFamily> {
        self.collect_snapshots(timeout)
            .await
            .0
            .into_iter()
            .map(Snapshot::into_proto)
            .collect()
    }
}

pub(super) fn compatible(existing: &Desc, next: &Desc) -> Result<()> {
    if existing.fq_name == next.fq_name {
        if existing.dim_hash != next.dim_hash {
            return Err(crate::Error::DescriptorConflict(format!(
                "incompatible descriptor '{}'",
                next.fq_name
            )));
        }
        if existing.id == next.id {
            return Err(crate::Error::AlreadyRegistered(format!(
                "descriptor '{}' already registered",
                next.fq_name
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn late_reply_after_reattachment_is_discarded() {
        let registry = MetricRegistry::new(None, HashMap::new(), false).unwrap();
        let (send, mut receive) = mpsc::channel(1);
        let cb = Arc::new(
            Callback::new(
                vec![Desc::new("x".into(), "X".into(), vec![], HashMap::new()).unwrap()],
                send,
            )
            .unwrap(),
        );
        registry.attach(cb.clone()).unwrap();
        let owner = async {
            let old = receive.recv().await.unwrap();
            registry.detach(cb.id).unwrap();
            registry.attach(cb.clone()).unwrap();
            assert!(old.reply.send(Ok(vec![])).is_ok());
        };
        let ((_, errors), ()) =
            tokio::join!(registry.collect_snapshots(Duration::from_secs(1)), owner);
        assert!(errors.iter().any(|e| e.contains("unregistered")));
    }
}
