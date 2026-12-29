use crate::instance::{Instance, InstanceGroup, InstanceId};
use serde::Deserialize;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestartPolicy {
    Never,
    OnFailure,
    Always,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RestartConfig {
    pub policy: RestartPolicy,
    pub delay_ms: u32,
    pub max_retries: u32,
}

impl Default for RestartConfig {
    fn default() -> Self {
        Self {
            policy: RestartPolicy::OnFailure,
            delay_ms: 1000,
            max_retries: 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    Completed,
    Failed,
    Stopped,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Pending(Instant),
    Running(InstanceId),
}

struct Slot {
    group_id: String,
    restart: RestartConfig,
    state: State,
    retries_left: u32,
}

pub struct Scheduler {
    slots: Vec<Slot>,
}

impl Scheduler {
    pub fn new<'a>(groups: impl IntoIterator<Item = &'a InstanceGroup>, now: Instant) -> Self {
        let mut scheduler = Self { slots: Vec::new() };
        for group in groups {
            scheduler.add(group, now);
        }
        scheduler
    }

    pub(crate) fn add(&mut self, group: &InstanceGroup, now: Instant) {
        self.slots.extend((0..group.scale.min).map(|_| Slot {
            group_id: group.id.clone(),
            restart: group.restart.clone(),
            state: State::Pending(now),
            retries_left: group.restart.max_retries,
        }));
    }

    /// Earliest time at which the executor should poll for a start.
    pub fn next_start(&self) -> Option<Instant> {
        self.slots
            .iter()
            .filter_map(|slot| match slot.state {
                State::Pending(at) => Some(at),
                State::Running(_) => None,
            })
            .min()
    }

    /// Claim every launch due by `now`. Report a failed launch through `on_exit` too.
    #[must_use]
    pub fn poll(&mut self, now: Instant) -> Vec<Instance> {
        let mut starts = Vec::new();
        for slot in &mut self.slots {
            if let State::Pending(at) = slot.state
                && at <= now
            {
                let instance = Instance {
                    id: InstanceId::next(),
                    group_id: slot.group_id.clone(),
                };
                slot.state = State::Running(instance.id);
                starts.push(instance);
            }
        }
        starts
    }

    /// Returns true when another launch has been scheduled for this slot.
    pub fn on_exit(&mut self, id: InstanceId, reason: ExitReason, now: Instant) -> bool {
        let Some(index) = self
            .slots
            .iter()
            .position(|s| s.state == State::Running(id))
        else {
            return false;
        };
        let slot = &mut self.slots[index];
        let restart = &slot.restart;
        let retry = match restart.policy {
            RestartPolicy::Never => false,
            RestartPolicy::OnFailure => reason == ExitReason::Failed,
            RestartPolicy::Always => reason != ExitReason::Stopped,
        };
        if retry && slot.retries_left > 0 {
            slot.retries_left -= 1;
            slot.state = State::Pending(now + Duration::from_millis(restart.delay_ms.into()));
            true
        } else {
            self.slots.swap_remove(index);
            false
        }
    }

    /// Cancel pending starts and return the runs the executor must stop now.
    #[must_use]
    pub fn shutdown(&mut self) -> Vec<InstanceId> {
        self.slots
            .drain(..)
            .filter_map(|slot| match slot.state {
                State::Running(id) => Some(id),
                State::Pending(_) => None,
            })
            .collect()
    }
}
