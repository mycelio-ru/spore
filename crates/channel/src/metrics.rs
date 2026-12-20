//! Optional native instruments. The runtime registers each handle in the selected registries.
use prometheus::{Gauge, HistogramVec, IntCounter, IntGauge};
use std::time::Instant;

#[derive(Clone, Default)]
pub struct Metrics {
    pub buffer: Option<BufferMetrics>,
    pub traffic: Option<Traffic>,
    pub pending: Option<Pending>,
    pub wait: Option<HistogramVec>,
    pub residence: Option<HistogramVec>,
}

#[derive(Clone)]
pub struct BufferMetrics {
    pub capacity: Gauge,
    pub depth: IntGauge,
    pub dropped: IntCounter,
}

#[derive(Clone)]
pub struct Traffic {
    pub accepted: IntCounter,
    pub delivered: IntCounter,
}

#[derive(Clone)]
pub struct Pending {
    pub send: IntGauge,
    pub recv: IntGauge,
}

#[derive(Clone, Copy)]
pub(super) enum Direction {
    Send,
    Recv,
}

pub(super) enum Outcome {
    Ready,
    Cancelled,
    Closed,
}

impl Direction {
    fn gauge(self, pending: &Pending) -> &IntGauge {
        match self {
            Self::Send => &pending.send,
            Self::Recv => &pending.recv,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::Recv => "recv",
        }
    }
}

impl Metrics {
    pub(super) fn waiting(&self, op: Direction) -> Option<Instant> {
        if let Some(pending) = &self.pending {
            op.gauge(pending).inc();
        }
        self.wait.as_ref().map(|_| Instant::now())
    }

    pub(super) fn finished(&self, op: Direction, start: Option<Instant>, outcome: Outcome) {
        if let Some(pending) = &self.pending {
            op.gauge(pending).dec();
        }
        if let (Some(wait), Some(start)) = (&self.wait, start) {
            let elapsed = start.elapsed().as_secs_f64();
            let outcome = match outcome {
                Outcome::Ready => "ready",
                Outcome::Cancelled => "cancelled",
                Outcome::Closed => "closed",
            };
            wait.with_label_values(&[op.label(), outcome])
                .observe(elapsed);
        }
    }

    pub(super) fn handoff(&self) {
        if let Some(traffic) = &self.traffic {
            traffic.accepted.inc();
            traffic.delivered.inc();
        }
    }
}
