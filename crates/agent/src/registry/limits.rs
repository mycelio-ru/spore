use super::{
    events::RegisteredTask,
    store::{Record, Scope, Store},
};
use crate::limits::{TERMINAL_EVENTS, Tokens};
use crate::registry::errors::AgentError;
use serde_json::{Value, json};
use std::{
    rc::Rc,
    time::{Duration, Instant},
};

type Task = Rc<RegisteredTask>;

impl Store {
    pub(super) fn lineage(&self, task: &Task) -> Vec<Task> {
        let mut chain = vec![task.clone()];
        while let Some(id) = &chain.last().unwrap().task.parent_id {
            let t = &task.task;
            let Some(Record::Task(parent)) = self.get(&t.owner_id, &t.initiator, &Scope::Tasks, id)
            else {
                unreachable!("registered task has a registered parent")
            };
            chain.push(parent);
        }
        chain.reverse();
        chain
    }

    pub(super) fn fail_limit(&self, task: &Task, code: &'static str) -> AgentError {
        let error = AgentError::new(
            crate::registry::errors::Kind::Agent,
            code,
            "agent",
            "Task resource limit exceeded",
        );
        if task.outcome().is_none() && !task.finishing.get() {
            self.interrupt_generation(task);
            task.record("limitReached", json!({"code":code}));
            self.fail_execution(task, &error);
        }
        error
    }

    pub(super) fn fail_execution(&self, task: &Task, error: &AgentError) {
        if task.database_registration.get()
            && let Some(scope) = task.execution.borrow().as_ref()
        {
            // The runner owns the transaction, even if a descendant exhausted the budget.
            if !task.finishing.replace(true) {
                task.pending_failure.set(Some(Box::new(error.clone())));
                scope.cancel();
            }
        } else {
            task.fail(crate::Status::Failed, error.clone());
        }
        self.cancel_children(task.clone());
    }

    pub(super) fn check_event_space(&self, task: &Task, count: usize) -> Result<(), AgentError> {
        if task.submitting() || task.starting.get() || task.finishing.get() || task.changing.get() {
            return Err(super::events::invalid_state());
        }
        // Reserve the tool outcome, model usage and status after a forwarded question.
        let reserve = usize::from(task.active_tool.borrow().is_some())
            + usize::from(task.generation.get().is_some())
            + usize::from(task.resume_after_input.get().is_some());
        if task.len() + reserve + TERMINAL_EVENTS + count > task.limits().max_events as usize {
            return Err(self.fail_limit(task, "STORAGE_LIMIT"));
        }
        Ok(())
    }

    pub(super) fn interrupt_generation(&self, task: &Task) {
        if task.generation.get().is_some() {
            Step::report(&self.lineage(task), &Value::Null);
        }
    }

    pub(super) fn restore_usage(&self, task: &Task) {
        if let Some(start) = task
            .len()
            .checked_sub(1)
            .and_then(|i| task.at(i))
            .filter(|e| e.meta.kind == "modelStart")
        {
            // The journal survived the process, its monotonic clock did not.
            Step::charge(&self.lineage(task), &start, None, &Value::Null);
        }
    }

    pub(super) fn start_tool(&self, task: &Task, data: &Value) -> Result<(), AgentError> {
        self.check_event_space(task, 1)?;
        if let Err(error) = self.save_call(task, data) {
            self.fail_execution(task, &error);
            return Err(error);
        }
        task.active_tool.replace(Some(data.clone()));
        Ok(())
    }

    pub fn record(&self, task: &Task, kind: &str, data: Value) -> Result<(), AgentError> {
        self.check_event_space(task, 1)?;
        task.record(kind, data);
        Ok(())
    }

    pub(super) fn deadline(&self, task: &Task) -> (Task, tokio::time::Instant) {
        let now = Instant::now();
        self.lineage(task)
            .into_iter()
            .map(|node| {
                let time = node.budget.borrow().remaining(node.limits(), now);
                (node, (now + time).into())
            })
            .min_by_key(|(_, at)| *at)
            .expect("task lineage is nonempty")
    }

    pub fn remaining(&self, task: &Task) -> Value {
        let now = Instant::now();
        let chain = self.lineage(task);
        let b = task.budget.borrow();
        let limits = task.limits();
        let mut tokens = u64::MAX;
        let mut time = Duration::MAX;
        for node in chain {
            let budget = node.budget.borrow();
            let cap = node.limits();
            tokens = tokens.min(
                u64::from(cap.max_tokens)
                    .saturating_sub(budget.tree.total_tokens.unwrap_or_default()),
            );
            time = time.min(budget.remaining(cap, now));
        }
        json!({"steps":limits.max_steps.saturating_sub(b.steps),"toolCalls":limits.max_tool_calls.saturating_sub(b.tool_calls),
            "tokens":tokens,"timeMs":time.as_millis()})
    }
}

// A step owns the active interval across model and tool awaits, never a Store borrow.
pub struct Step {
    pub(super) knowledge: super::recall::Knowledge,
    chain: Vec<Task>,
    phase: usize,
}

impl Step {
    pub fn begin(store: &Store, task: &Task) -> Result<Self, AgentError> {
        store.checkpoint(task)?;
        if task.status() != crate::Status::Working {
            return Err(super::events::invalid_state());
        }
        let chain = store.lineage(task);
        let now = Instant::now();
        let continuing = task.remote_observe.get() || task.prompt.borrow().pending.is_some();
        Self::check(store, &chain, now, !continuing)?;
        if task.len() + TERMINAL_EVENTS >= task.limits().max_events as usize {
            return Err(store.fail_limit(task, "STORAGE_LIMIT"));
        }
        if !continuing {
            if task.budget.borrow().steps >= task.limits().max_steps {
                return Err(store.fail_limit(task, "STEP_LIMIT"));
            }
            task.budget.borrow_mut().steps += 1;
        }
        Ok(Self::enter(chain, now))
    }

    // Charge admission hooks to the same lineage without consuming a generation step.
    pub(super) fn admission(store: &Store, task: &Task) -> Self {
        Self::enter(store.lineage(task), Instant::now())
    }

    fn enter(chain: Vec<Task>, now: Instant) -> Self {
        for node in &chain {
            node.budget.borrow_mut().enter(now);
        }
        Self {
            knowledge: Default::default(),
            phase: chain.last().unwrap().phase_id.get(),
            chain,
        }
    }

    pub(super) fn active(&self) -> Result<&Task, AgentError> {
        let task = self.chain.last().unwrap();
        task.check_phase(self.phase)?;
        Ok(task)
    }

    pub(super) fn prepare_request(
        &self,
        store: &Store,
        window: crate::window::Window,
        entries: Vec<crate::window::Entry>,
        mut options: Value,
    ) -> Result<(Vec<inference::llm::Message>, Value), AgentError> {
        let task = self.active()?;
        Self::check(store, &self.chain, Instant::now(), true)?;
        let size = entries.len();
        let mut plan = window.fit(entries, &options);
        let capacity = window.capacity;
        let reserved = window.reserved;
        let input = capacity - reserved;
        let left =
            |cap: u32, count: Option<u64>| u64::from(cap).saturating_sub(count.unwrap_or_default());
        if !self.knowledge.is_empty() {
            let mut available = input as u64;
            for node in &self.chain {
                let spent = node.budget.borrow().tree;
                let limits = node.limits();
                available = available
                    .min(left(limits.max_input_tokens, spent.input_tokens))
                    .min(
                        left(limits.max_tokens, spent.total_tokens).saturating_sub(reserved as u64),
                    );
            }
            let remaining = (available as usize).saturating_sub(plan.used);
            window.include_data(&mut plan, self.knowledge.fit(remaining));
        }
        let used = plan.used;
        let snapshot = json!({"capacity":capacity, "reserved":reserved, "used":used,
            "remaining":input.saturating_sub(used), "estimated":true});
        task.window.replace(Some(snapshot.clone()));
        if plan.warning {
            store.record(
                task,
                "contextWarning",
                json!({"used":plan.before,"limit":input,"estimated":true}),
            )?;
        }
        if plan.before != used {
            let change =
                json!({"strategy":"truncate","before":plan.before,"after":used,"estimated":true});
            store.record(task, "contextCompacting", change.clone())?;
            store.record(task, "contextCompacted", change)?;
            if task.database_registration.get() {
                task.prompt.borrow_mut().internal.insert(
                    task.len(),
                    json!({"strategy":"truncate","size":size,"removed":plan.removed}).into(),
                );
            }
        }
        if used > input {
            store.record(task, "contextOverflow", snapshot)?;
            let error = AgentError::new(
                crate::registry::errors::Kind::Agent,
                "CONTEXT_OVERFLOW",
                "agent",
                "Context window exceeded",
            );
            store.fail_execution(task, &error);
            return Err(error);
        }
        let mut output = reserved as u64;
        for node in &self.chain {
            let spent = node.budget.borrow().tree;
            let limits = node.limits();
            output = output
                .min(left(limits.max_output_tokens, spent.output_tokens))
                .min(left(limits.max_tokens, spent.total_tokens).saturating_sub(used as u64));
            if output == 0 || used as u64 > left(limits.max_input_tokens, spent.input_tokens) {
                return Err(store.fail_limit(node, "TOKEN_LIMIT"));
            }
        }
        options["maxTokens"] = output.into();
        Ok((plan.messages, options))
    }

    pub(super) fn start_generation(
        &self,
        store: &Store,
        model: &str,
        request_id: &str,
    ) -> Result<(), AgentError> {
        let task = self.active()?;
        // Reserve the usage event even if another producer emits while the model runs.
        store.check_event_space(task, 2)?;
        let index = task.len();
        task.record(
            "modelStart",
            json!({"modelId":model,"requestId":request_id}),
        );
        task.generation.set(Some((index, Instant::now())));
        Ok(())
    }

    fn report(chain: &[Task], usage: &Value) {
        let task = chain.last().unwrap();
        let Some((index, started)) = task.generation.take() else {
            return;
        };
        let start = task.at(index).expect("active modelStart");
        Self::charge(chain, &start, Some(started.elapsed()), usage);
    }

    fn charge(chain: &[Task], start: &crate::Event, duration: Option<Duration>, usage: &Value) {
        let task = chain.last().unwrap();
        let tokens = Tokens::reported(usage);
        task.budget.borrow_mut().own.add(tokens);
        for node in chain {
            node.budget.borrow_mut().tree.add(tokens);
        }
        let mut data = json!(tokens);
        data["requestId"] = start.data["requestId"].clone();
        data["modelId"] = start.data["modelId"].clone();
        data["durationMs"] = json!(duration.map(|d| d.as_millis()));
        task.record("usage", data);
    }

    pub(super) fn usage(&self, store: &Store, usage: &Value) -> Result<(), AgentError> {
        Self::report(&self.chain, usage);
        Self::check(store, &self.chain, Instant::now(), false)
    }

    fn check(
        store: &Store,
        chain: &[Task],
        now: Instant,
        before_request: bool,
    ) -> Result<(), AgentError> {
        for node in chain {
            if node.outcome().is_some() {
                return Err(AgentError::new(
                    crate::registry::errors::Kind::Agent,
                    "TASK_CLOSED",
                    "agent",
                    "Task already finished",
                ));
            }
            let budget = node.budget.borrow();
            if budget.remaining(node.limits(), now).is_zero() {
                drop(budget);
                return Err(store.fail_limit(node, "TIME_LIMIT"));
            }
            if budget.tree.exhausted(node.limits(), before_request) {
                drop(budget);
                return Err(store.fail_limit(node, "TOKEN_LIMIT"));
            }
        }
        Ok(())
    }

    pub fn tool(&self, store: &Store) -> Result<(), AgentError> {
        Self::check(store, &self.chain, Instant::now(), false)?;
        let task = self.chain.last().unwrap();
        if task.budget.borrow().tool_calls >= task.limits().max_tool_calls {
            return Err(store.fail_limit(task, "TOOL_CALL_LIMIT"));
        }
        task.budget.borrow_mut().tool_calls += 1;
        Ok(())
    }
}

impl Drop for Step {
    fn drop(&mut self) {
        let now = Instant::now();
        for node in &self.chain {
            node.budget.borrow_mut().leave(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Concurrency, Request, Status, limits::Limits};
    use std::sync::Arc;
    fn create(store: &mut Store, parent: Option<&Task>, limits: Limits) -> Task {
        let scope = parent.map_or(Scope::Tasks, |p| Scope::Children(p.task.id.clone()));
        let request = Arc::new(Request {
            message: Arc::new(inference::llm::Message::Text {
                role: "user".into(),
                content: "Hi".into(),
            }),
            metadata: json!({}),
            priority: 0,
            require_approval: false,
            detached: false,
            tools: None,
            limits: Default::default(),
        });
        let Ok(Record::Task(task)) = store.task(
            "a",
            "u",
            &scope,
            Concurrency::Sequential,
            limits,
            request,
            vec![],
            vec![],
        ) else {
            panic!("task expected")
        };
        use crate::registry::events::Command;
        store.transition(&task, Command::Submit).unwrap();
        store
            .transition(&task, Command::Start(Default::default()))
            .unwrap();
        task
    }

    #[test]
    fn window_overflow_and_shared_generation_budget() {
        use crate::window::{Entry, Settings};
        let mut store = Store::default();
        let root = create(
            &mut store,
            None,
            Limits {
                max_tokens: 12,
                ..Default::default()
            },
        );
        let child = create(&mut store, Some(&root), Limits::default());
        let step = Step::begin(&store, &child).unwrap();
        let entries = || {
            vec![Entry {
                message: inference::llm::Message::Text {
                    role: "user".into(),
                    content: "Hi".into(),
                },
                pinned: false,
            }]
        };
        let window = Settings::default().resolve(None).unwrap();
        let (_, options) = step
            .prepare_request(&store, window, entries(), json!({}))
            .unwrap();
        assert_eq!(options["maxTokens"], 3);
        assert_eq!(child.window.borrow().as_ref().unwrap()["used"], 9);
        let tiny = Settings::default().resolve(10.try_into().ok()).unwrap();
        let err = step
            .prepare_request(&store, tiny, entries(), json!({}))
            .err()
            .unwrap();
        assert_eq!(err.code, "CONTEXT_OVERFLOW");
        assert!(child.status() == Status::Failed && root.status() == Status::Working);
        let events = child.snapshot();
        assert_eq!(events[events.len() - 3].meta.kind, "contextOverflow");
    }

    #[test]
    fn in_flight_usage_has_space_even_when_another_event_exhausts_the_limit() {
        let mut store = Store::default();
        let task = create(
            &mut store,
            None,
            Limits {
                max_events: 9,
                ..Default::default()
            },
        );
        let step = Step::begin(&store, &task).unwrap();
        step.start_generation(&store, "chat", "r1").unwrap();
        assert_eq!(
            store.record(&task, "progress", json!(1)).unwrap_err().code,
            "STORAGE_LIMIT"
        );
        assert_eq!(task.len(), 9);
        let usage = task.at(5).unwrap();
        assert_eq!(usage.meta.kind, "usage");
        assert_eq!(usage.data["incomplete"], true);
        assert!(task.budget.borrow().tree.incomplete);
        assert!(task.generation.get().is_none());
    }

    #[test]
    fn shared_tokens_and_terminal_status() {
        let mut store = Store::default();
        let root = create(
            &mut store,
            None,
            Limits {
                max_tokens: 10,
                ..Default::default()
            },
        );
        let child = create(&mut store, Some(&root), Limits::default());
        let sibling = create(&mut store, Some(&root), Limits::default());
        let step = Step::begin(&store, &root).unwrap();
        step.start_generation(&store, "chat", "r1").unwrap();
        step.usage(&store, &json!({"totalTokens":4})).unwrap();
        step.usage(&store, &json!({"totalTokens":4})).unwrap();
        assert_eq!(store.remaining(&child)["tokens"], 6);
        assert!(root.budget.borrow().own.incomplete);
        let next = Step::begin(&store, &child).unwrap();
        next.start_generation(&store, "chat", "r2").unwrap();
        let err = next.usage(&store, &json!({"totalTokens":7})).unwrap_err();
        assert_eq!(err.code, "TOKEN_LIMIT");
        assert_eq!(root.budget.borrow().tree.total_tokens, Some(11));
        assert_eq!(root.budget.borrow().own.total_tokens, Some(4));
        assert!(
            root.status() == Status::Failed
                && child.status() == Status::Canceled
                && sibling.status() == Status::Canceled
        );
        assert_eq!(store.remaining(&child)["tokens"], 0);
        assert_eq!(step.tool(&store).unwrap_err().code, "TASK_CLOSED");
    }

    #[test]
    fn missing_usage_and_independent_input_and_output_caps() {
        let mut store = Store::default();
        for field in ["inputTokens", "outputTokens"] {
            let limits = Limits {
                max_input_tokens: 2,
                max_output_tokens: 2,
                ..Default::default()
            };
            let task = create(&mut store, None, limits);
            let first = Step::begin(&store, &task).unwrap();
            first.start_generation(&store, "chat", "r1").unwrap();
            first.usage(&store, &Value::Null).unwrap();
            assert!(task.budget.borrow().tree.total_tokens.is_none());
            assert!(task.budget.borrow().own.incomplete);
            drop(first);
            let second = Step::begin(&store, &task).unwrap();
            second.start_generation(&store, "chat", "r2").unwrap();
            let err = second.usage(&store, &json!({(field):3})).unwrap_err();
            assert_eq!(err.code, "TOKEN_LIMIT");
        }
    }

    #[test]
    fn last_allowed_step_can_finish_and_guards_release_active_time() {
        let mut store = Store::default();
        let limits = Limits {
            max_steps: 1,
            max_tool_calls: 1,
            max_tokens: 10,
            ..Default::default()
        };
        let t = create(&mut store, None, limits);
        let step = Step::begin(&store, &t).unwrap();
        step.start_generation(&store, "chat", "r1").unwrap();
        step.usage(
            &store,
            &json!({"inputTokens":7,"outputTokens":3,"totalTokens":10}),
        )
        .unwrap();
        step.tool(&store).unwrap();
        drop(step);
        let now = Instant::now();
        let b = t.budget.borrow();
        assert_eq!(
            b.remaining(limits, now),
            b.remaining(limits, now + Duration::from_secs(5))
        );
        assert!(t.finish(
            t.phase_id.get(),
            Ok(json!({"message":{"role":"assistant","content":"ok"},"finishReason":"stop"}))
        ));
        let t = create(&mut store, None, limits);
        drop(Step::begin(&store, &t).unwrap());
        assert_eq!(Step::begin(&store, &t).err().unwrap().code, "STEP_LIMIT");
        let t = create(&mut store, None, limits);
        let step = Step::begin(&store, &t).unwrap();
        step.tool(&store).unwrap();
        assert_eq!(step.tool(&store).unwrap_err().code, "TOOL_CALL_LIMIT");
        let t = create(&mut store, None, limits);
        t.budget.borrow_mut().enter(now);
        t.budget.borrow_mut().leave(now + Duration::from_secs(300));
        assert_eq!(Step::begin(&store, &t).err().unwrap().code, "TIME_LIMIT");
    }
}
