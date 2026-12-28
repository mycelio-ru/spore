use super::{Agent, Registry};
use crate::{
    Runtime,
    access::Access,
    bindings::Resources,
    execution::ExecutionContext,
    executor::hooks::{Hook, Observers, Point, Queue, now},
    tools::Selection,
};
use serde_json::{Value, json};
use std::{cell::Cell, rc::Rc, sync::Arc};
use tokio::sync::watch;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Stage {
    Forking,
    Starting,
    Ready,
    Denied,
}

pub(super) struct Activation {
    hooks: Arc<[Hook]>,
    turn: std::sync::Weak<crate::executor::fiber::Turn>,
    scope: ExecutionContext,
    id: String,
    parent: Option<String>,
    temporary: bool,
    model: String,
    tool_count: usize,
    pub(super) stage: Cell<Stage>,
}

impl Activation {
    pub(super) fn new(
        id: &str,
        agent: &Agent,
        caller: Option<&Access>,
        parent: Option<&str>,
        turn: std::sync::Weak<crate::executor::fiber::Turn>,
    ) -> Option<Rc<Self>> {
        let Selection::Agent {
            executor,
            hooks,
            ids,
            ..
        } = &agent.tools
        else {
            unreachable!("validated agent tools")
        };
        let has = |a, b| hooks.iter().any(|h| h.point == a || h.point == b);
        let stage = if parent.is_some() && has(Point::BeforeFork, Point::AfterFork) {
            Stage::Forking
        } else if has(Point::BeforeStart, Point::AfterReady) {
            Stage::Starting
        } else if has(Point::BeforeDispose, Point::AfterDispose) {
            Stage::Ready
        } else {
            return None;
        };
        let access = caller.map_or_else(|| executor.clone(), |a| a.delegate(executor));
        Some(Rc::new(Self {
            hooks: hooks.clone(),
            turn,
            scope: ExecutionContext::root(access),
            id: id.into(),
            parent: parent.map(str::to_owned),
            temporary: caller.is_some(),
            model: agent.model.clone(),
            tool_count: ids.len(),
            stage: Cell::new(stage),
        }))
    }

    fn snapshot(&self) -> Value {
        let subject = &self.scope.access.subject;
        json!({
            "subject":subject, "executionId":subject, "metadata":{}, "timestamp":now(),
            "agent":{"id":self.id,"temporary":self.temporary,"parentId":self.parent},
            "model":{"id":self.model}
        })
    }

    fn observers(&self, point: Point, event: &Value, queue: &Queue) -> Option<Observers> {
        Observers::prepare(
            point,
            self.hooks.iter(),
            &self.scope.access.subject,
            event,
            &self.scope.access,
            queue,
        )
    }

    pub(super) fn notify_disposal(&self, point: Point, reason: &str, queue: &Queue) {
        if point == Point::BeforeDispose {
            self.scope.cancel();
        }
        if self.stage.get() == Stage::Forking || !self.hooks.iter().any(|hook| hook.point == point)
        {
            return;
        }
        let mut event = self.snapshot();
        event["reason"] = reason.into();
        event["ready"] = (self.stage.get() == Stage::Ready).into();
        if let Some(mut observers) = self.observers(point, &event, queue) {
            observers.enqueue_remaining();
        }
    }

    pub(super) async fn start(
        &self,
        runtime: &Runtime,
        resources: &Resources,
        stop: &watch::Receiver<bool>,
    ) {
        if self.stage.get() == Stage::Ready {
            return;
        }
        let allowed = async |point: Point, scope: &ExecutionContext, event: &Value| {
            for hook in self.hooks.iter().filter(|h| h.point == point) {
                let mut local = resources.clone();
                local.execution = scope.clone();
                if runtime
                    .hook(hook, local, stop.clone(), Some(event))
                    .await
                    .is_err()
                {
                    return false;
                }
            }
            true
        };
        let checks = async {
            if self.stage.get() == Stage::Forking
                && let Some(parent) = &self.parent
            {
                // The child inherits the parent's executor rights, but fork runs as the parent.
                let mut scope = self.scope.clone();
                scope.access.subject = format!("agent:{parent}");
                let id = format!("fork:{}", self.id);
                let event = json!({
                    "id":format!("{id}:beforeFork"),"name":"beforeFork","phase":"before",
                    "subject":scope.access.subject,"executionId":id,"metadata":{},"timestamp":now(),
                    "agent":{"id":parent},"child":{"id":self.id},
                    "model":{"id":self.model},"toolCount":self.tool_count
                });
                let after = Observers::prepare(
                    Point::AfterFork,
                    self.hooks.iter(),
                    &id,
                    &event,
                    &scope.access,
                    &runtime.call_notifications,
                );
                let accepted = allowed(Point::BeforeFork, &scope, &event).await;
                if accepted {
                    self.stage.set(Stage::Starting);
                } else if !*stop.borrow() {
                    resources.agents.reject_start(&self.id);
                }
                if let Some(mut after) = after {
                    after.started = accepted;
                    after.outcome(if accepted {
                        Ok((&event["child"], "success"))
                    } else {
                        Err("FORK_ACCESS_DENIED")
                    });
                    runtime.dispatch_observers(after, resources, stop).await;
                }
                if !accepted {
                    return Stage::Denied;
                }
            }
            let mut event = self.snapshot();
            event["id"] = format!("{}:beforeStart", self.scope.access.subject).into();
            event["name"] = "beforeStart".into();
            event["phase"] = "before".into();
            if !allowed(Point::BeforeStart, &self.scope, &event).await {
                if self.temporary && !*stop.borrow() {
                    resources.agents.reject_start(&self.id);
                }
                return Stage::Denied;
            }
            event["timestamp"] = json!(now());
            if let Some(after) =
                self.observers(Point::AfterReady, &event, &runtime.call_notifications)
            {
                runtime.dispatch_observers(after, resources, stop).await;
            }
            Stage::Ready
        };
        if let Ok(stage) = self.scope.run(checks).await
            && !*stop.borrow()
        {
            self.stage.set(stage);
        }
    }
}

impl Registry {
    pub(crate) async fn start_configured(
        &self,
        runtime: &Runtime,
        resources: &Resources,
        stop: &watch::Receiver<bool>,
    ) -> anyhow::Result<()> {
        for (id, agent) in self.agents.iter() {
            if *stop.borrow() {
                break;
            }
            let Some(start) = Activation::new(id, agent, None, None, Default::default()) else {
                continue;
            };
            self.store
                .borrow_mut()
                .activations
                .insert(id.clone(), start.clone());
            start.start(runtime, resources, stop).await;
            if start.stage.get() == Stage::Denied && !*stop.borrow() {
                anyhow::bail!("agent '{id}': AGENT_START_DENIED");
            }
        }
        Ok(())
    }

    pub(super) fn stage(&self, id: &str) -> Stage {
        self.store.borrow().stage(id)
    }
}

impl super::store::Store {
    pub(super) fn stage(&self, id: &str) -> Stage {
        self.activations
            .get(id)
            .map_or(Stage::Ready, |s| s.stage.get())
    }

    pub(super) fn pending_starts(&mut self) -> Vec<Rc<Activation>> {
        let mut starts = Vec::new();
        // Restored descendants can all be registered before the first parent has started.
        self.pending_starts.retain(|id| {
            let start = &self.activations[id];
            if start.turn.strong_count() != 0 {
                return true;
            }
            if let Some(parent) = start
                .parent
                .as_ref()
                .and_then(|id| self.activations.get(id))
                && parent.stage.get() != Stage::Ready
            {
                return true;
            }
            starts.push(start.clone());
            false
        });
        starts
    }
}
