//! Native instruments are shared by every registry selected for the same measurement.
use super::{Binding, Destinations, Entity, MetricCatalog, MetricRegistry};
use anyhow::Result;
use prometheus::{
    Histogram, HistogramOpts, HistogramVec, IntCounter, IntCounterVec, IntGauge, Opts,
    core::Collector,
};
use std::time::{Duration, Instant};

struct Targets<'a> {
    registries: Vec<&'a MetricRegistry>,
    label: &'static str,
    id: &'a str,
}

impl Targets<'_> {
    fn opts(&self, name: &str, help: &str) -> Opts {
        Opts::new(name, help).const_label(self.label, self.id)
    }

    fn register<C: Collector + Clone + 'static>(&self, collector: C) -> Result<C> {
        for registry in &self.registries {
            registry.register(Box::new(collector.clone()))?;
        }
        Ok(collector)
    }
}

impl MetricCatalog {
    fn targets<'a>(
        &'a self,
        dest: &Destinations,
        group: &str,
        label: &'static str,
        id: &'a str,
    ) -> Option<Targets<'a>> {
        let registries: Vec<_> = dest
            .iter()
            .filter(|(_, groups)| groups.contains(group))
            .map(|(key, _)| self.get(key).expect("validated registry"))
            .collect();
        (!registries.is_empty()).then_some(Targets {
            registries,
            label,
            id,
        })
    }

    pub(crate) fn bind_model(
        &mut self,
        id: &str,
        provider: crate::config::ModelProvider,
        bindings: Vec<Binding>,
    ) -> Result<()> {
        self.bind(Entity::Model, id, bindings)?;
        let Some(dest) = self.bindings(Entity::Model, id) else {
            return Ok(());
        };
        let provider = match provider {
            crate::config::ModelProvider::Cpu => "cpu",
            crate::config::ModelProvider::Cuda { .. } => "cuda",
        };
        let inference = self
            .targets(dest, "inference", "model", id)
            .map(|t| -> Result<_> {
                let count = t
                    .opts(
                        "spore_model_inference_total",
                        "Native model runs by outcome.",
                    )
                    .const_label("provider", provider);
                let duration = t
                    .opts(
                        "spore_model_inference_duration_seconds",
                        "Native model run duration in seconds.",
                    )
                    .const_label("provider", provider);
                Ok(Inference {
                    count: t.register(IntCounterVec::new(count, &["result"])?)?,
                    duration: t.register(HistogramVec::new(duration.into(), &["result"])?)?,
                })
            })
            .transpose()?;
        let queue = self
            .targets(dest, "queue", "model", id)
            .map(|t| {
                let opts = t
                    .opts(
                        "spore_model_queue_duration_seconds",
                        "Time to acquire the model session in seconds.",
                    )
                    .const_label("provider", provider);
                t.register(Histogram::with_opts(opts.into())?)
            })
            .transpose()?;
        self.models.insert(
            id.to_owned(),
            std::sync::Arc::new(ModelMetrics { inference, queue }),
        );
        Ok(())
    }

    pub(super) fn bind_instruments(
        &mut self,
        kind: Entity,
        id: &str,
        dest: &Destinations,
    ) -> Result<()> {
        let group = |name, label| self.targets(dest, name, label, id);
        match kind {
            Entity::Channel => {
                use channel::metrics::{BufferMetrics, Metrics, Pending, Traffic};
                let metrics = Metrics {
                    buffer: group("buffer", "channel")
                        .map(|t| -> Result<_> {
                            let capacity = t
                                .opts("spore_channel_capacity", "Configured capacity in messages.");
                            let depth =
                                t.opts("spore_channel_queue_depth", "Messages in the buffer.");
                            let dropped = t.opts(
                                "spore_channel_dropped_total",
                                "Messages evicted by the drop policy.",
                            );
                            Ok(BufferMetrics {
                                capacity: t.register(prometheus::Gauge::with_opts(capacity)?)?,
                                depth: t.register(IntGauge::with_opts(depth)?)?,
                                dropped: t.register(IntCounter::with_opts(dropped)?)?,
                            })
                        })
                        .transpose()?,
                    traffic: group("traffic", "channel")
                        .map(|t| -> Result<_> {
                            let accepted = t.opts(
                                "spore_channel_accepted_total",
                                "Messages accepted by the channel.",
                            );
                            let delivered = t.opts(
                                "spore_channel_delivered_total",
                                "Messages delivered to readers.",
                            );
                            Ok(Traffic {
                                accepted: t.register(IntCounter::with_opts(accepted)?)?,
                                delivered: t.register(IntCounter::with_opts(delivered)?)?,
                            })
                        })
                        .transpose()?,
                    pending: group("pending", "channel")
                        .map(|t| -> Result<_> {
                            let opts = t.opts(
                                "spore_channel_pending_operations",
                                "Registered operations waiting for delivery or buffer space.",
                            );
                            let pending =
                                t.register(prometheus::IntGaugeVec::new(opts, &["operation"])?)?;
                            Ok(Pending {
                                send: pending.with_label_values(&["send"]),
                                recv: pending.with_label_values(&["recv"]),
                            })
                        })
                        .transpose()?,
                    wait: group("wait", "channel")
                        .map(|t| {
                            let opts = t.opts(
                                "spore_channel_wait_duration_seconds",
                                "Registered send or receive wait in seconds.",
                            );
                            t.register(HistogramVec::new(opts.into(), &["operation", "outcome"])?)
                        })
                        .transpose()?,
                    residence: group("residence", "channel")
                        .map(|t| {
                            let opts = t.opts(
                                "spore_channel_queue_residence_seconds",
                                "Time a message spent in the buffer in seconds.",
                            );
                            t.register(HistogramVec::new(opts.into(), &["outcome"])?)
                        })
                        .transpose()?,
                };
                self.channels.insert(id.to_owned(), metrics);
            }
            Entity::Instance => {
                let metrics = InstanceMetrics {
                    hooks: group("hooks", "group")
                        .map(|t| -> Result<_> {
                            Ok(HookMetrics {
                                duration: t.register(HistogramVec::new(
                                    t.opts(
                                        "spore_instance_hook_duration_seconds",
                                        "Instance hook calls including JS setup and cleanup.",
                                    )
                                    .into(),
                                    &["hook", "result"],
                                )?)?,
                                dropped: t.register(IntCounterVec::new(
                                    t.opts(
                                        "spore_instance_hook_dropped_total",
                                        "Notifications skipped due to queue overflow.",
                                    ),
                                    &["hook"],
                                )?)?,
                            })
                        })
                        .transpose()?,
                    lifecycle: group("lifecycle", "group")
                        .map(|t| -> Result<_> {
                            Ok(Lifecycle {
                                starts: t.register(IntCounter::with_opts(
                                    t.opts("spore_instance_starts_total", "Instance launches."),
                                )?)?,
                                exits: t.register(IntCounterVec::new(
                                    t.opts(
                                        "spore_instance_exits_total",
                                        "Finished instances by exit reason.",
                                    ),
                                    &["reason"],
                                )?)?,
                                running: t.register(IntGauge::with_opts(t.opts(
                                    "spore_instance_running",
                                    "Currently running instances.",
                                ))?)?,
                            })
                        })
                        .transpose()?,
                    restarts: group("restarts", "group")
                        .map(|t| {
                            t.register(IntCounter::with_opts(t.opts(
                                "spore_instance_restarts_scheduled_total",
                                "Scheduled instance restarts.",
                            ))?)
                        })
                        .transpose()?,
                    duration: group("duration", "group")
                        .map(|t| {
                            t.register(Histogram::with_opts(
                                t.opts(
                                    "spore_instance_run_duration_seconds",
                                    "Instance lifetime including cleanup in seconds.",
                                )
                                .into(),
                            )?)
                        })
                        .transpose()?,
                };
                self.instances.insert(id.to_owned(), metrics);
            }
            Entity::Database => {
                let metrics = DatabaseMetrics {
                    open: group("open", "database")
                        .map(|t| -> Result<_> {
                            Ok(Open {
                                total: t.register(IntCounterVec::new(
                                    t.opts(
                                        "spore_database_open_total",
                                        "Database connection attempts.",
                                    ),
                                    &["result"],
                                )?)?,
                                duration: t.register(Histogram::with_opts(
                                    t.opts(
                                        "spore_database_open_duration_seconds",
                                        "Time to open the configured database in seconds.",
                                    )
                                    .into(),
                                )?)?,
                            })
                        })
                        .transpose()?,
                    requests: group("requests", "database")
                        .map(|t| -> Result<_> {
                            Ok(Requests {
                                total: t.register(IntCounterVec::new(
                                    t.opts(
                                        "spore_database_requests_total",
                                        "Completed database operations.",
                                    ),
                                    &["operation", "result"],
                                )?)?,
                                duration: t.register(HistogramVec::new(
                                    HistogramOpts::from(t.opts(
                                        "spore_database_request_duration_seconds",
                                        "Database operation duration in seconds.",
                                    )),
                                    &["operation"],
                                )?)?,
                                in_flight: t.register(IntGauge::with_opts(t.opts(
                                    "spore_database_requests_in_flight",
                                    "Database operations currently in progress.",
                                ))?)?,
                            })
                        })
                        .transpose()?,
                    statements: group("statements", "database")
                        .map(|t| {
                            t.register(Histogram::with_opts(
                                t.opts(
                                    "spore_database_statement_duration_seconds",
                                    "Server-reported statement execution time in seconds.",
                                )
                                .into(),
                            )?)
                        })
                        .transpose()?,
                };
                self.databases
                    .insert(id.to_owned(), std::sync::Arc::new(metrics));
            }
            Entity::Volume => {
                let io = group("io", "volume")
                    .map(|t| -> Result<_> {
                        let ops = t.opts(
                            "spore_volume_operations_total",
                            "Filesystem volume operations by outcome.",
                        );
                        let read = t.opts(
                            "spore_volume_read_bytes_total",
                            "Bytes returned by successful reads.",
                        );
                        let written = t.opts(
                            "spore_volume_written_bytes_total",
                            "Bytes published by successful writes.",
                        );
                        Ok(volume::metrics::Io {
                            operations: t
                                .register(IntCounterVec::new(ops, &["operation", "result"])?)?,
                            read_bytes: t.register(IntCounter::with_opts(read)?)?,
                            written_bytes: t.register(IntCounter::with_opts(written)?)?,
                        })
                    })
                    .transpose()?;
                let timing = group("timing", "volume")
                    .map(|t| {
                        let opts = t.opts(
                            "spore_volume_operation_duration_seconds",
                            "Volume operation duration in seconds.",
                        );
                        t.register(HistogramVec::new(opts.into(), &["operation"])?)
                    })
                    .transpose()?;
                self.volumes
                    .insert(id.to_owned(), volume::metrics::Metrics { io, timing });
            }
            Entity::Module => {
                let parse = group("parse", "module")
                    .map(|t| {
                        let opts = t.opts(
                            "spore_module_parse_total",
                            "Module entrypoint parse attempts by outcome.",
                        );
                        t.register(IntCounterVec::new(opts, &["result"])?)
                    })
                    .transpose()?;
                let timing = group("timing", "module")
                    .map(|t| {
                        let opts = t.opts(
                            "spore_module_parse_duration_seconds",
                            "Module entrypoint load and parse duration in seconds.",
                        );
                        t.register(Histogram::with_opts(opts.into())?)
                    })
                    .transpose()?;
                let contexts = group("contexts", "module")
                    .map(|t| -> Result<_> {
                        Ok(ContextMetrics {
                            active: t.register(IntGauge::with_opts(t.opts(
                                "spore_js_contexts_active",
                                "JS contexts being prepared or running.",
                            ))?)?,
                            creation: t.register(Histogram::with_opts(
                                t.opts(
                                    "spore_js_context_creation_duration_seconds",
                                    "JS context and binding setup duration in seconds.",
                                )
                                .into(),
                            )?)?,
                            lifetime: t.register(HistogramVec::new(
                                t.opts(
                                    "spore_js_context_lifetime_seconds",
                                    "JS context lifetime through cleanup, by outcome.",
                                )
                                .into(),
                                &["result"],
                            )?)?,
                        })
                    })
                    .transpose()?;
                self.modules.insert(
                    id.to_owned(),
                    ModuleMetrics {
                        parse,
                        timing,
                        contexts,
                    },
                );
            }
            // Model metrics also require the configured provider, supplied by bind_model.
            Entity::Model => {}
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct ModuleMetrics {
    pub(crate) parse: Option<IntCounterVec>,
    pub(crate) timing: Option<Histogram>,
    pub(crate) contexts: Option<ContextMetrics>,
}

pub(crate) struct ContextMetrics {
    active: IntGauge,
    pub(crate) creation: Histogram,
    lifetime: HistogramVec,
}

impl ContextMetrics {
    pub(crate) fn start(&self) -> ContextRun {
        self.active.inc();
        ContextRun {
            active: self.active.clone(),
            lifetime: self.lifetime.clone(),
            started: Instant::now(),
            result: "error",
        }
    }
}

pub(crate) struct ContextRun {
    active: IntGauge,
    lifetime: HistogramVec,
    started: Instant,
    pub(crate) result: &'static str,
}

impl Drop for ContextRun {
    fn drop(&mut self) {
        self.active.dec();
        self.lifetime
            .with_label_values(&[self.result])
            .observe(self.started.elapsed().as_secs_f64());
    }
}

pub(crate) struct ModelMetrics {
    inference: Option<Inference>,
    pub(crate) queue: Option<Histogram>,
}

struct Inference {
    count: IntCounterVec,
    duration: HistogramVec,
}

impl ModelMetrics {
    pub(crate) fn run<T>(&self, action: impl FnOnce() -> Result<T>) -> Result<T> {
        let Some(metrics) = &self.inference else {
            return action();
        };
        let start = Instant::now();
        let result = action();
        let elapsed = start.elapsed().as_secs_f64();
        let outcome = if result.is_ok() { "ok" } else { "error" };
        metrics.count.with_label_values(&[outcome]).inc();
        metrics
            .duration
            .with_label_values(&[outcome])
            .observe(elapsed);
        result
    }
}

pub(crate) struct HookMetrics {
    pub duration: HistogramVec,
    pub dropped: IntCounterVec,
}

#[derive(Default)]
pub(crate) struct InstanceMetrics {
    pub hooks: Option<HookMetrics>,
    lifecycle: Option<Lifecycle>,
    restarts: Option<IntCounter>,
    duration: Option<Histogram>,
}
struct Lifecycle {
    starts: IntCounter,
    exits: IntCounterVec,
    running: IntGauge,
}
impl InstanceMetrics {
    pub(crate) fn start(&self) -> InstanceRun<'_> {
        if let Some(l) = &self.lifecycle {
            l.starts.inc();
            l.running.inc();
        }
        InstanceRun {
            metrics: self,
            started: self.duration.as_ref().map(|_| Instant::now()),
            reason: "stopped",
        }
    }
    pub(crate) fn restart(&self) {
        if let Some(restarts) = &self.restarts {
            restarts.inc();
        }
    }
}
pub(crate) struct InstanceRun<'a> {
    metrics: &'a InstanceMetrics,
    started: Option<Instant>,
    pub(crate) reason: &'static str,
}
impl Drop for InstanceRun<'_> {
    fn drop(&mut self) {
        if let Some(l) = &self.metrics.lifecycle {
            l.running.dec();
            l.exits.with_label_values(&[self.reason]).inc();
        }
        if let (Some(h), Some(started)) = (&self.metrics.duration, self.started) {
            h.observe(started.elapsed().as_secs_f64());
        }
    }
}

#[derive(Default)]
pub(crate) struct DatabaseMetrics {
    pub(crate) open: Option<Open>,
    requests: Option<Requests>,
    statements: Option<Histogram>,
}
pub(crate) struct Open {
    pub(crate) total: IntCounterVec,
    pub(crate) duration: Histogram,
}
struct Requests {
    total: IntCounterVec,
    duration: HistogramVec,
    in_flight: IntGauge,
}

impl DatabaseMetrics {
    pub(crate) fn statement(&self, elapsed: Option<Duration>) {
        if let (Some(h), Some(d)) = (&self.statements, elapsed) {
            h.observe(d.as_secs_f64());
        }
    }
    pub(crate) fn start(&self, operation: &'static str) -> Request<'_> {
        Request {
            measured: self.requests.as_ref().map(|r| {
                r.in_flight.inc();
                (r, Instant::now())
            }),
            operation,
            result: "cancelled",
        }
    }
}

pub(crate) struct Request<'a> {
    measured: Option<(&'a Requests, Instant)>,
    operation: &'static str,
    result: &'static str,
}
impl Request<'_> {
    pub(crate) fn finish<T, E: Into<anyhow::Error>>(self, result: Result<T, E>) -> Result<T> {
        match result {
            Ok(value) => {
                self.end("ok");
                Ok(value)
            }
            Err(e) => Err(self.failed(e)),
        }
    }

    pub(crate) fn failed(self, error: impl Into<anyhow::Error>) -> anyhow::Error {
        let error = error.into();
        self.end(match error.downcast_ref::<database::Error>() {
            Some(database::Error::OutcomeUnknown(_)) => "outcome_unknown",
            Some(database::Error::Statement { .. }) => "statement_error",
            Some(database::Error::Conversion { .. }) => "conversion_error",
            _ if error
                .downcast_ref::<database::surrealdb::Error>()
                .is_some_and(|e| e.is_connection()) =>
            {
                "outcome_unknown"
            }
            _ => "error",
        });
        error
    }

    pub(crate) fn end(mut self, result: &'static str) {
        self.result = result;
    }
}

impl Drop for Request<'_> {
    fn drop(&mut self) {
        if let Some((r, started)) = self.measured {
            r.duration
                .with_label_values(&[self.operation])
                .observe(started.elapsed().as_secs_f64());
            r.total
                .with_label_values(&[self.operation, self.result])
                .inc();
            r.in_flight.dec();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::Binding;
    use database::{Database, Timeouts};

    #[tokio::test]
    async fn request_timeout_preserves_unknown_outcome() -> Result<()> {
        let mut catalog = MetricCatalog::default();
        catalog.bind(Entity::Database, "db", vec![Binding::default()])?;
        let metrics = &catalog.databases["db"];
        let db = Database::init(Timeouts {
            request: Duration::from_millis(5),
            ..Default::default()
        });
        let request = metrics.start("query");
        let counters = metrics.requests.as_ref().unwrap();
        assert_eq!(counters.in_flight.get(), 1);
        let result = db.request::<()>(std::future::pending()).await;
        assert!(request.finish(result).unwrap_err().is::<database::Error>());
        assert_eq!(counters.in_flight.get(), 0);
        assert_eq!(
            counters
                .total
                .with_label_values(&["query", "outcome_unknown"])
                .get(),
            1
        );
        Ok(())
    }
}
