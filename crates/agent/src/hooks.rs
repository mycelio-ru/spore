use access::Access;
use serde_json::{Value, json};
use std::{
    rc::{Rc, Weak},
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc;

#[derive(Clone, Copy, PartialEq)]
pub enum Point {
    BeforeStart,
    AfterReady,
    BeforeDelegate,
    AfterDelegate,
    BeforeFork,
    AfterFork,
    BeforeDispose,
    AfterDispose,
    BeforeTool,
    AfterTool,
    BeforeRun,
    AfterRun,
    OnPause,
    OnResume,
    OnCancel,
    BeforeStep,
    AfterStep,
    BeforeModel,
    AfterModel,
}

impl Point {
    pub fn name(self) -> &'static str {
        match self {
            Self::BeforeStart => "beforeStart",
            Self::AfterReady => "afterReady",
            Self::BeforeDelegate => "beforeDelegate",
            Self::AfterDelegate => "afterDelegate",
            Self::BeforeFork => "beforeFork",
            Self::AfterFork => "afterFork",
            Self::BeforeDispose => "beforeDispose",
            Self::AfterDispose => "afterDispose",
            Self::BeforeTool => "beforeTool",
            Self::AfterTool => "afterTool",
            Self::BeforeRun => "beforeRun",
            Self::AfterRun => "afterRun",
            Self::OnPause => "onPause",
            Self::OnResume => "onResume",
            Self::OnCancel => "onCancel",
            Self::BeforeStep => "beforeStep",
            Self::AfterStep => "afterStep",
            Self::BeforeModel => "beforeModel",
            Self::AfterModel => "afterModel",
        }
    }

    pub fn agent_lifecycle(self) -> bool {
        matches!(
            self,
            Self::BeforeStart
                | Self::AfterReady
                | Self::BeforeDelegate
                | Self::BeforeFork
                | Self::AfterDelegate
                | Self::AfterFork
                | Self::BeforeDispose
                | Self::AfterDispose
        )
    }

    pub fn before(self) -> bool {
        matches!(
            self,
            Self::BeforeStart
                | Self::BeforeDelegate
                | Self::BeforeFork
                | Self::BeforeTool
                | Self::BeforeModel
                | Self::BeforeStep
                | Self::BeforeRun
        )
    }
}

#[derive(Clone)]
pub enum Proposal {
    Approval(String),
    Response(Value),
}

#[derive(Clone)]
pub struct Hook {
    pub point: Point,
    pub module: String,
    pub handler: String,
    pub background: bool,
    pub binding: String,
}

impl Hook {
    pub fn recovery_id(&self) -> String {
        self.binding.clone()
    }

    pub fn key(&self) -> (Point, &str, &str) {
        (self.point, &self.module, &self.handler)
    }
}

pub fn now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

pub type Queue = Weak<mpsc::Sender<Notice>>;

pub struct Notice {
    pub hook: Hook,
    pub event: Rc<Value>,
    pub access: Access,
}

// A task waiting for input must not keep its own registry or the runtime alive.
pub struct Observers {
    hooks: std::collections::VecDeque<Hook>,
    event: Rc<Value>,
    access: Access,
    queue: Queue,
    pub started: bool,
}

impl Observers {
    pub fn prepare<'a>(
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

    pub fn outcome(&mut self, result: Result<(&Value, &'static str), &str>) {
        if let Ok((value, _)) = result
            && self.event["sensitive"] != true
        {
            Rc::make_mut(&mut self.event)["result"] = value.clone();
        }
        self.record_outcome(result.map(|(_, outcome)| outcome));
    }

    fn record_outcome(&mut self, result: Result<&str, &str>) {
        let event = Rc::make_mut(&mut self.event);
        event["timestamp"] = json!(now());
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

    pub fn run_outcome(&mut self, status: &str, usage: Value, error: Option<&str>) {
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

    pub fn discard(mut self) {
        self.hooks.clear();
    }

    pub fn enqueue_remaining(&mut self) {
        while let Some(notice) = self.next() {
            self.enqueue(notice);
        }
    }

    pub async fn dispatch(mut self, run: impl AsyncFn(Notice)) {
        while let Some(notice) = self.next() {
            if notice.hook.background {
                self.enqueue(notice);
            } else {
                run(notice).await;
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
