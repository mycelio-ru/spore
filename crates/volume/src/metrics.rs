use anyhow::Result;
use prometheus::{HistogramVec, IntCounter, IntCounterVec};
use std::time::Instant;

#[derive(Clone, Default)]
pub struct Metrics {
    pub io: Option<Io>,
    pub timing: Option<HistogramVec>,
}

#[derive(Clone)]
pub struct Io {
    pub operations: IntCounterVec,
    pub read_bytes: IntCounter,
    pub written_bytes: IntCounter,
}

impl Metrics {
    pub(super) fn measure<T>(
        &self,
        op: &'static str,
        action: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let start = self.timing.as_ref().map(|_| Instant::now());
        let result = action();
        if let (Some(timing), Some(start)) = (&self.timing, start) {
            let elapsed = start.elapsed().as_secs_f64();
            timing.with_label_values(&[op]).observe(elapsed);
        }
        if let Some(io) = &self.io {
            io.operations
                .with_label_values(&[op, if result.is_ok() { "ok" } else { "error" }])
                .inc();
        }
        result
    }
}
