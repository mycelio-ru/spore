use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QueueOverflow {
    Reject,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all(serialize = "camelCase"))]
pub struct Limits {
    #[serde(skip_serializing)]
    pub max_concurrent_tasks: u32,
    #[serde(skip_serializing)]
    pub max_queue_size: u32,
    #[serde(skip_serializing)]
    pub queue_overflow: QueueOverflow,
    pub max_steps: u32,
    pub max_tool_calls: u32,
    pub max_input_tokens: u32,
    pub max_output_tokens: u32,
    pub max_tokens: u32,
    pub timeout_ms: u32,
    pub input_timeout_ms: u32,
    pub max_events: u32,
    pub max_tool_result_bytes: u32,
    pub max_artifact_bytes: u32,
    #[serde(skip_serializing)]
    pub max_storage_bytes: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_concurrent_tasks: 8,
            max_queue_size: 100,
            queue_overflow: QueueOverflow::Reject,
            max_steps: 32,
            max_tool_calls: 100,
            max_input_tokens: 49152,
            max_output_tokens: 16384,
            max_tokens: 65536,
            timeout_ms: 300000,
            input_timeout_ms: 3_600_000,
            max_events: 10000,
            max_tool_result_bytes: 1024 * 1024,
            max_artifact_bytes: 10 * 1024 * 1024,
            max_storage_bytes: 256 * 1024 * 1024,
        }
    }
}

// Reserve room for a reference even when every call in a batch returns a large result.
pub const MIN_TOOL_RESULT_BYTES: u32 = 128;

// Registration takes two events. Reserve three more for success or a limit failure.
pub const TERMINAL_EVENTS: usize = 3;

impl Limits {
    pub fn valid(self) -> bool {
        self.max_concurrent_tasks > 0
            && self.max_queue_size > 0
            && self.max_steps > 0
            && self.max_tool_result_bytes >= MIN_TOOL_RESULT_BYTES
            && self.timeout_ms > 0
            && self.input_timeout_ms > 0
            && self.max_events as usize >= 2 + TERMINAL_EVENTS
    }

    pub fn for_executor(self, executor: Self) -> Self {
        Self {
            max_steps: self.max_steps.min(executor.max_steps),
            max_tool_calls: self.max_tool_calls.min(executor.max_tool_calls),
            max_input_tokens: self.max_input_tokens.min(executor.max_input_tokens),
            max_output_tokens: self.max_output_tokens.min(executor.max_output_tokens),
            max_tokens: self.max_tokens.min(executor.max_tokens),
            timeout_ms: self.timeout_ms.min(executor.timeout_ms),
            input_timeout_ms: self.input_timeout_ms.min(executor.input_timeout_ms),
            max_events: self.max_events.min(executor.max_events),
            max_tool_result_bytes: self
                .max_tool_result_bytes
                .min(executor.max_tool_result_bytes),
            max_artifact_bytes: self.max_artifact_bytes.min(executor.max_artifact_bytes),
            ..executor
        }
    }

    pub fn tightened(mut self, overrides: &Overrides) -> Option<Self> {
        for (field, n) in &overrides.0 {
            let limit = match field {
                Field::MaxSteps => &mut self.max_steps,
                Field::MaxToolCalls => &mut self.max_tool_calls,
                Field::MaxInputTokens => &mut self.max_input_tokens,
                Field::MaxOutputTokens => &mut self.max_output_tokens,
                Field::MaxTokens => &mut self.max_tokens,
                Field::TimeoutMs => &mut self.timeout_ms,
                Field::InputTimeoutMs => &mut self.input_timeout_ms,
                Field::MaxEvents => &mut self.max_events,
                Field::MaxToolResultBytes => &mut self.max_tool_result_bytes,
                Field::MaxArtifactBytes => &mut self.max_artifact_bytes,
            };
            if n > limit {
                return None;
            }
            *limit = *n;
        }
        self.valid().then_some(self)
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
enum Field {
    MaxSteps,
    MaxToolCalls,
    MaxInputTokens,
    MaxOutputTokens,
    MaxTokens,
    TimeoutMs,
    InputTimeoutMs,
    MaxEvents,
    MaxToolResultBytes,
    MaxArtifactBytes,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub struct Overrides(std::collections::BTreeMap<Field, u32>);

#[derive(Default, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub incomplete: bool,
}

impl Tokens {
    pub fn reported(value: &Value) -> Self {
        let input_tokens = value["inputTokens"].as_u64();
        let output_tokens = value["outputTokens"].as_u64();
        let total_tokens = value["totalTokens"].as_u64();
        Self {
            input_tokens,
            output_tokens,
            total_tokens,
            incomplete: value["incomplete"] == true
                || input_tokens.is_none()
                || output_tokens.is_none()
                || total_tokens.is_none(),
        }
    }

    pub fn add(&mut self, other: Self) {
        for (total, n) in [
            (&mut self.input_tokens, other.input_tokens),
            (&mut self.output_tokens, other.output_tokens),
            (&mut self.total_tokens, other.total_tokens),
        ] {
            if let Some(n) = n {
                *total = Some(total.unwrap_or_default().saturating_add(n));
            }
        }
        self.incomplete |= other.incomplete;
    }

    pub fn exhausted(self, limits: Limits, before_request: bool) -> bool {
        [
            (self.input_tokens, limits.max_input_tokens),
            (self.output_tokens, limits.max_output_tokens),
            (self.total_tokens, limits.max_tokens),
        ]
        .into_iter()
        .any(|(used, cap)| {
            let n = used.unwrap_or_default();
            n > u64::from(cap) || (before_request && n == u64::from(cap))
        })
    }
}

#[derive(Default)]
pub struct Budget {
    pub steps: u32,
    pub tool_calls: u32,
    pub own: Tokens,
    pub tree: Tokens,
    elapsed: Duration,
    active: usize,
    since: Option<Instant>,
}

impl Budget {
    pub fn enter(&mut self, now: Instant) {
        self.active += 1;
        self.since.get_or_insert(now);
    }

    pub fn leave(&mut self, now: Instant) {
        self.active -= 1;
        if self.active == 0 {
            self.elapsed += now.duration_since(self.since.take().expect("active interval"));
        }
    }

    pub fn elapsed(&self, now: Instant) -> Duration {
        self.elapsed
            + self
                .since
                .map_or(Duration::ZERO, |start| now.duration_since(start))
    }

    pub fn restored(elapsed: Duration) -> Self {
        Self {
            elapsed,
            ..Self::default()
        }
    }

    pub fn remaining(&self, limits: Limits, now: Instant) -> Duration {
        Duration::from_millis(limits.timeout_ms.into()).saturating_sub(self.elapsed(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlapping_intervals_count_once_and_idle_time_is_free() {
        let mut b = Budget::default();
        let start = Instant::now();
        let at = |n| start + Duration::from_millis(n);
        b.enter(start);
        b.enter(at(3));
        b.leave(at(6));
        b.leave(at(10));
        b.enter(at(100));
        assert_eq!(b.remaining(Limits::default(), at(101)).as_millis(), 299989);
    }
}
