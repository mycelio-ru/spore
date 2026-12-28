use super::{Hook, Point, Resources, Value, json, watch};
use crate::{access::Access, bindings, execution::ExecutionContext};
use std::{
    path::Path,
    rc::{Rc, Weak},
};
use tokio::sync::mpsc;

pub(crate) type Queue = Weak<mpsc::Sender<Notice>>;

pub(crate) struct Notice {
    hook: Hook,
    event: Rc<Value>,
    access: Access,
}

impl Notice {
    async fn run(
        self,
        root: &Path,
        channels: &bindings::Registry,
        mut resources: Resources,
        stop: watch::Receiver<bool>,
    ) {
        // The runtime has already stopped accepting work when shutdown observers run.
        let cleanup = matches!(self.hook.point, Point::BeforeDispose | Point::AfterDispose);
        let (_guard, stop) = if cleanup {
            let (tx, rx) = watch::channel(false);
            (Some(tx), rx)
        } else if *stop.borrow() {
            return;
        } else {
            (None, stop)
        };
        resources.execution.access = self.access;
        if self
            .hook
            .run(root, channels, resources, stop.clone(), Some(&self.event))
            .await
            .is_err()
            && !*stop.borrow()
        {
            tracing::warn!(hook = %self.event["id"], "observer failed");
        }
    }
}

impl crate::Runtime {
    pub(crate) async fn dispatch_observers(
        &self,
        observers: Observers,
        resources: &Resources,
        stop: &watch::Receiver<bool>,
    ) {
        observers
            .dispatch(
                &self.config.module_dir,
                &self.published_channels,
                resources,
                stop,
            )
            .await;
    }

    pub(crate) async fn observe_calls(
        &self,
        mut notices: mpsc::Receiver<Notice>,
        resources: &Resources,
        stop: watch::Receiver<bool>,
    ) {
        while let Some(notice) = notices.recv().await {
            notice
                .run(
                    &self.config.module_dir,
                    &self.published_channels,
                    resources.clone(),
                    stop.clone(),
                )
                .await;
        }
    }
}

// A task waiting for input must not keep its own registry or the runtime alive.
pub(crate) struct Observers {
    hooks: std::collections::VecDeque<Hook>,
    event: Rc<Value>,
    access: Access,
    queue: Queue,
    pub(crate) started: bool,
}

impl Observers {
    pub(crate) fn prepare<'a>(
        point: Point,
        handlers: impl Iterator<Item = &'a Hook>,
        id: &str,
        event: &Value,
        access: &Access,
        queue: &Queue,
    ) -> Option<Self> {
        let hooks: std::collections::VecDeque<_> =
            handlers.filter(|h| h.point == point).cloned().collect();
        if hooks.is_empty() {
            return None;
        }
        let mut snapshot = event.clone();
        snapshot["name"] = point.name().into();
        snapshot["phase"] = if point == Point::BeforeDispose {
            "before"
        } else {
            "after"
        }
        .into();
        snapshot["id"] = format!("{id}:{}", point.name()).into();
        Some(Self {
            hooks,
            event: Rc::new(snapshot),
            access: access.clone(),
            queue: queue.clone(),
            started: false,
        })
    }

    pub(crate) fn outcome(&mut self, result: Result<(&Value, &'static str), &str>) {
        if let Ok((value, _)) = result
            && self.event["sensitive"] != true
        {
            Rc::make_mut(&mut self.event)["result"] = value.clone();
        }
        self.record_outcome(result.map(|(_, outcome)| outcome));
    }

    fn record_outcome(&mut self, result: Result<&str, &str>) {
        let event = Rc::make_mut(&mut self.event);
        event["timestamp"] = json!(super::now());
        event["started"] = self.started.into();
        let status = match result {
            Ok(outcome) => outcome,
            Err(code) => {
                let code = match code {
                    "TOOL_TIMEOUT" | "TOOL_CANCELLED" | "TOOL_INVALID_RESULT" if self.started => {
                        "UNKNOWN_TOOL_RESULT"
                    }
                    other => other,
                };
                event["error"] = json!({"code":code});
                match code {
                    "TOOL_ACCESS_DENIED"
                    | "MODEL_ACCESS_DENIED"
                    | "STEP_ACCESS_DENIED"
                    | "DELEGATE_ACCESS_DENIED"
                    | "FORK_ACCESS_DENIED"
                    | "RUN_ACCESS_DENIED" => "denied",
                    "TOOL_CANCELLED" | "MODEL_CANCELLED" | "STEP_CANCELLED"
                    | "DELEGATE_CANCELLED" | "FORK_CANCELLED" | "RUN_CANCELLED" => "canceled",
                    "UNKNOWN_TOOL_RESULT" => "unknown",
                    _ => "error",
                }
            }
        };
        event["outcome"] = status.into();
    }

    pub(crate) fn run_outcome(&mut self, status: &str, usage: Value, error: Option<&str>) {
        self.record_outcome(error.map_or(Ok("success"), Err));
        let event = Rc::make_mut(&mut self.event);
        event["status"] = status.into();
        event["usage"] = usage;
    }

    fn enqueue(&self, notice: Notice) {
        if self
            .queue
            .upgrade()
            .is_none_or(|q| q.try_send(notice).is_err())
        {
            tracing::warn!(hook = %self.event["id"], "observer queue unavailable or full");
        }
    }

    fn next(&mut self) -> Option<Notice> {
        Some(Notice {
            hook: self.hooks.pop_front()?,
            event: self.event.clone(),
            access: self.access.clone(),
        })
    }

    pub(crate) fn discard(mut self) {
        self.hooks.clear();
    }

    pub(crate) fn enqueue_remaining(&mut self) {
        while let Some(notice) = self.next() {
            self.enqueue(notice);
        }
    }

    pub(crate) async fn dispatch(
        mut self,
        root: &Path,
        channels: &bindings::Registry,
        resources: &Resources,
        stop: &watch::Receiver<bool>,
    ) {
        while let Some(notice) = self.next() {
            if notice.hook.background {
                self.enqueue(notice);
            } else {
                let mut resources = resources.clone();
                resources.execution = ExecutionContext::current();
                notice.run(root, channels, resources, stop.clone()).await;
            }
        }
    }
}

impl Drop for Observers {
    fn drop(&mut self) {
        if self.hooks.is_empty() {
            return;
        }
        // Cancellation drops the calling future. Its canceled branch cannot run observers.
        if self.hooks[0].point == Point::AfterReady {
            return;
        }
        if self.event.get("outcome").is_none() {
            let code = match self.hooks[0].point {
                Point::AfterModel => "MODEL_CANCELLED",
                Point::AfterStep => "STEP_CANCELLED",
                Point::AfterRun => "RUN_CANCELLED",
                Point::AfterDelegate => "DELEGATE_CANCELLED",
                Point::AfterFork => "FORK_CANCELLED",
                _ => "TOOL_CANCELLED",
            };
            self.outcome(Err(code));
        }
        self.enqueue_remaining();
    }
}
