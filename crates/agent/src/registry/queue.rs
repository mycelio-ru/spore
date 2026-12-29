use super::{events::RegisteredTask, store::Store};
use crate::registry::Turn;
use crate::{Concurrency, Status};
use std::{cmp::Reverse, rc::Rc, time::Instant};

struct Entry {
    task: Rc<RegisteredTask>,
    queued_at: Instant,
    turn: std::sync::Weak<Turn>,
}

#[derive(Default)]
pub(super) struct Queue {
    // Keep the original submission order across pauses and input requests.
    accepted: Vec<Entry>,
    sequence: u64,
    paused: bool,
    resumed: std::sync::Weak<Turn>,
    draining: bool,
}

impl Queue {
    fn queued(&self) -> usize {
        self.accepted
            .iter()
            .filter(|e| e.task.status() == Status::Submitted)
            .count()
    }

    fn next(&self, store: &Store, now: Instant) -> Option<Rc<RegisteredTask>> {
        if self.paused || self.resumed.strong_count() != 0 {
            return None;
        }
        let limit = self
            .accepted
            .iter()
            .find(|e| !e.task.submitting())?
            .task
            .limits()
            .max_concurrent_tasks as usize;
        let running = self
            .accepted
            .iter()
            .filter(|e| {
                e.task.starting.get() || (e.task.status() == Status::Working && !e.task.parked())
            })
            .count();
        if running >= limit {
            return None;
        }
        self.accepted
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                let t = &e.task;
                !t.starting.get()
                    && !t.finishing.get()
                    && !t.changing.get()
                    && e.turn.strong_count() == 0
                    && (t.status() == Status::Submitted || (t.parked() && !t.has_delegates()))
                    && (!t.is_input_job.get()
                        || store.lineage(t)[0]
                            .input_source()
                            .wait_deadline
                            .get()
                            .is_none_or(|deadline| tokio::time::Instant::now() < deadline))
                    && (t.task.owner_id == t.executor_id()
                        || store.stage(&t.task.owner_id) == super::startup::Stage::Ready)
                    && (t.concurrency != Concurrency::Sequential
                        || store
                            .context_head(t)
                            .is_some_and(|head| Rc::ptr_eq(&head, t)))
            })
            .max_by_key(|(index, e)| {
                let age = now.saturating_duration_since(e.queued_at).as_secs() / 30;
                (
                    i64::from(e.task.task.request.priority) + age as i64,
                    Reverse(e.queued_at),
                    Reverse(*index),
                )
            })
            .map(|(_, e)| e.task.clone())
    }
}

impl Store {
    fn queue<T>(&self, id: &str, f: impl FnOnce(&mut Queue) -> T) -> T {
        let mut queues = self.queues.borrow_mut();
        let queue = queues.entry(id.into()).or_default();
        queue.accepted.retain(|e| {
            if e.task.outcome().is_none() {
                return true;
            }
            if e.task.concurrency != Concurrency::Parallel {
                self.context_head(&e.task);
            }
            false
        });
        f(queue)
    }

    // A single context can submit to several executors. Pauses retain its original order.
    fn context_head(&self, task: &RegisteredTask) -> Option<Rc<RegisteredTask>> {
        let mut contexts = self.contexts.borrow_mut();
        let pending = contexts.get_mut(&task.task.context_id)?;
        while pending.front().is_some_and(|t| t.outcome().is_some()) {
            pending.pop_front();
        }
        if pending.is_empty() {
            contexts.remove(&task.task.context_id);
            return None;
        }
        pending.front().cloned()
    }

    pub(super) fn rejection(
        &self,
        t: &RegisteredTask,
        executor: &str,
        capacity: u32,
    ) -> Option<&'static str> {
        self.queue(executor, |q| {
            if q.draining {
                Some("AGENT_DRAINING")
            } else if t.concurrency == Concurrency::Reject && self.context_head(t).is_some() {
                Some("CONTEXT_BUSY")
            } else if q
                .accepted
                .iter()
                .filter(|e| e.task.submitting() || e.task.status() == Status::Submitted)
                .count()
                >= capacity as usize
            {
                Some("QUEUE_FULL")
            } else {
                None
            }
        })
    }

    pub(super) fn enqueue(&self, task: &Rc<RegisteredTask>) {
        self.reserve_slot(task.executor_id(), task);
    }

    // A created task reserves capacity and its context position but cannot run yet.
    pub(super) fn reserve_slot(&self, executor: &str, task: &Rc<RegisteredTask>) {
        self.wake.notify_one();
        self.queue(executor, |q| {
            let now = Instant::now();
            if let Some(e) = q.accepted.iter_mut().find(|e| Rc::ptr_eq(&e.task, task)) {
                e.queued_at = now;
                e.turn = Turn::defer(&self.wake);
            } else {
                if task.submission.get() == 0 {
                    task.submission.set(q.sequence.saturating_add(1));
                }
                q.sequence = q.sequence.max(task.submission.get());
                if task.concurrency != Concurrency::Parallel {
                    self.contexts
                        .borrow_mut()
                        .entry(task.task.context_id.clone())
                        .or_default()
                        .push_back(task.clone());
                }
                q.accepted.push(Entry {
                    task: task.clone(),
                    queued_at: now,
                    turn: Turn::defer(&self.wake),
                });
            }
        });
    }

    pub(super) fn release_slot(&self, executor: &str, task: &Rc<RegisteredTask>) {
        if let Some(q) = self.queues.borrow_mut().get_mut(executor) {
            q.accepted.retain(|entry| !Rc::ptr_eq(&entry.task, task));
        }
        let mut contexts = self.contexts.borrow_mut();
        if let Some(waiting) = contexts.get_mut(&task.task.context_id) {
            waiting.retain(|t| !Rc::ptr_eq(t, task));
            if waiting.is_empty() {
                contexts.remove(&task.task.context_id);
            }
        }
        task.release_submission();
        self.wake.notify_one();
    }

    pub(super) fn merge_builder_queues(&mut self, staged: &mut Store) {
        // Delegations can join an existing queue, including one paused by another instance.
        for (id, queue) in staged.queues.get_mut() {
            let current = self.queues.get_mut().entry(id.clone()).or_default();
            current.sequence = current.sequence.max(queue.sequence);
            current.accepted.append(&mut queue.accepted);
        }
    }

    pub(super) fn restore_queue_order(&self) {
        // Registry iteration follows creation time, while a sequential context follows submission order.
        let now = Instant::now();
        for queue in self.queues.borrow_mut().values_mut() {
            queue.accepted.sort_by_key(|e| e.task.submission.get());
            for e in &mut queue.accepted {
                e.queued_at = now;
            }
        }
        for waiting in self.contexts.borrow_mut().values_mut() {
            waiting
                .make_contiguous()
                .sort_by_key(|t| t.submission.get());
        }
    }

    pub(super) fn has_pending(&self, id: &str) -> bool {
        self.registering.values().any(|t| t.task.owner_id == id)
            || self.queues.borrow().iter().any(|(executor, queue)| {
                queue.accepted.iter().any(|entry| {
                    (executor == id || entry.task.task.owner_id == id)
                        && entry.task.outcome().is_none()
                })
            })
    }

    pub(super) fn next_expiry(&self) -> Option<(tokio::time::Instant, Rc<RegisteredTask>, usize)> {
        self.queues
            .borrow()
            .values()
            .flat_map(|queue| &queue.accepted)
            .map(|entry| &entry.task)
            .filter(|task| {
                !task.changing.get()
                    && !task.finishing.get()
                    && matches!(
                        task.status(),
                        Status::InputRequired | Status::ApprovalRequired
                    )
            })
            .filter_map(|task| Some((task.wait_deadline.get()?, task.clone(), task.phase_id.get())))
            .min_by_key(|(at, ..)| *at)
    }

    pub fn next_ready(&self, id: &str) -> Option<Rc<RegisteredTask>> {
        self.queue(id, |q| q.next(self, Instant::now()))
    }

    #[cfg(any(test, feature = "test-utils"))]
    pub fn queued(&self, id: &str) -> usize {
        self.queue(id, |q| q.queued())
    }

    pub fn stats(&self, id: &str, limit: u32) -> serde_json::Value {
        self.queue(id, |q| {
            let mut running = 0usize;
            let mut reserved = 0;
            let mut waiting = 0;
            let mut paused = 0;
            for e in &q.accepted {
                match e.task.status() {
                    Status::Submitted if e.task.starting.get() => reserved += 1,
                    Status::Working if e.task.parked() => waiting += 1,
                    Status::Working => running += 1,
                    Status::Paused => paused += 1,
                    s if s.waiting() => waiting += 1,
                    _ => {}
                }
            }
            let available = if q.paused {
                0
            } else {
                (limit as usize).saturating_sub(running + reserved)
            };
            serde_json::json!({
                "running": running, "queued": q.queued(), "waiting": waiting,
                "paused": paused, "available": available
            })
        })
    }

    pub fn pause_agent(&self, id: &str, paused: bool) {
        self.queue(id, |q| {
            if q.paused && !paused {
                q.resumed = Turn::defer(&self.wake);
            }
            q.paused = paused;
        });
        self.wake.notify_one();
    }

    pub fn drain_agent(&self, id: &str) -> Vec<Rc<RegisteredTask>> {
        self.queue(id, |q| {
            q.draining = true;
            q.accepted.iter().map(|e| e.task.clone()).collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{
        events::Command,
        store::{Record, Scope},
    };
    use crate::{Request, limits::Limits};
    use serde_json::json;
    use std::{sync::Arc, time::Duration};

    fn task(store: &mut Store, ctx: &str, priority: i32, slots: u32) -> Rc<RegisteredTask> {
        let request = Arc::new(Request {
            limits: Default::default(),
            message: Arc::new(inference::llm::Message::Text {
                role: "user".into(),
                content: "hi".into(),
            }),
            metadata: json!({}),
            priority,
            require_approval: false,
            detached: false,
            tools: None,
        });
        let limits = Limits {
            max_concurrent_tasks: slots,
            ..Default::default()
        };
        let Ok(Record::Task(t)) = store.task(
            "a",
            "u",
            &Scope::Context(ctx.into()),
            Concurrency::Parallel,
            limits,
            request,
            vec![],
            vec![],
        ) else {
            panic!("task expected")
        };
        t
    }

    fn start(store: &Store, t: &Rc<RegisteredTask>) {
        assert!(Rc::ptr_eq(&store.next_ready("a").unwrap(), t));
        store
            .transition(t, Command::Start(Default::default()))
            .unwrap();
    }

    #[test]
    fn pending_finish_keeps_the_public_log_unchanged_until_commit() -> anyhow::Result<()> {
        let mut store = Store::default();
        let ctx = store.context("a", "u", Concurrency::Parallel);
        let task = task(&mut store, &ctx.id, 0, 1);
        store.transition(&task, Command::Submit)?;
        start(&store, &task);
        let count = task.len();
        let finish = task
            .prepare_finish(
                Ok(json!({"message":{"role":"assistant","content":"ok"},"finishReason":"stop"})),
                crate::Status::Failed,
                crate::registry::events::now(),
            )
            .unwrap();
        task.finishing.set(true);

        assert!(store.record(&task, "late", json!(1)).is_err());
        assert!(store.check_event_space(&task, 1).is_err());
        assert!(store.transition(&task, Command::Pause).is_err());
        store.cancel(task.clone());
        assert_eq!(task.len(), count);
        assert_eq!(task.status(), crate::Status::Working);
        task.finishing.set(false);
        assert!(task.publish_finish(finish));
        assert_eq!(task.len(), count + 3);
        assert_eq!(task.status(), crate::Status::Completed);
        Ok(())
    }

    #[tokio::test]
    async fn active_stream_reader_gets_a_turn_before_the_last_batch_fills_the_buffer()
    -> anyhow::Result<()> {
        let mut store = Store::default();
        let ctx = store.context("a", "u", Concurrency::Parallel);
        let task = task(&mut store, &ctx.id, 0, 1);
        store.transition(&task, Command::Submit)?;
        start(&store, &task);
        let mut caller = access::Access::default();
        caller.subject = "u".into();
        let cursor = task.subscribe(None, false).unwrap();
        task.delta("r", "first".into()).await;
        let (mut cursor, _) = task.next_worker_event(&caller, cursor).await?.unwrap();
        for _ in 2..48 {
            task.delta("r", "x".into()).await;
        }
        let mut batch = Box::pin(task.delta("r", "last".into()));
        assert!(futures_util::poll!(&mut batch).is_pending()); // yield every 16 fragments
        assert!(futures_util::poll!(&mut batch).is_pending()); // wait for reader progress
        for _ in 2..=32 {
            (cursor, _) = task.next_worker_event(&caller, cursor).await?.unwrap();
        }
        assert!(futures_util::poll!(&mut batch).is_ready());
        Ok(())
    }

    #[tokio::test]
    async fn reservation_holds_capacity_and_context_until_commit_or_rollback() {
        let mut store = Store::default();
        let ctx = store.context("a", "u", Concurrency::Reject);
        let pending = task(&mut store, &ctx.id, 0, 1);
        let other = task(&mut store, &ctx.id, 0, 1);
        let separate = store.context("a", "u", Concurrency::Parallel);
        let independent = task(&mut store, &separate.id, 0, 1);
        store.reserve_slot("b", &pending);
        assert!(store.busy("b") && store.next_ready("b").is_none());
        assert_eq!(store.queued("b"), 0);
        assert_eq!(store.rejection(&other, "a", 1), Some("CONTEXT_BUSY"));
        assert_eq!(store.rejection(&independent, "b", 1), Some("QUEUE_FULL"));
        assert!(
            store
                .check_admission(&pending, "a", pending.limits())
                .is_err()
        );
        assert_eq!(store.drain_agent("b").len(), 1);
        let mut drain = Box::pin(pending.wait_drained("b"));
        assert!(futures_util::poll!(&mut drain).is_pending());
        store.release_slot("b", &pending);
        assert!(futures_util::poll!(&mut drain).is_ready());
        assert!(!store.busy("b"));
        store.transition(&pending, Command::Submit).unwrap();
        start(&store, &pending);
    }

    #[test]
    fn pending_start_holds_one_slot_and_cannot_be_selected_twice() {
        let mut store = Store::default();
        let ctx = store.context("a", "u", Concurrency::Parallel);
        let first = task(&mut store, &ctx.id, 0, 2);
        let peer = task(&mut store, &ctx.id, 0, 2);
        let waiting = task(&mut store, &ctx.id, 0, 2);
        for t in [&first, &peer, &waiting] {
            store.transition(t, Command::Submit).unwrap();
        }
        first.starting.set(true);
        assert!(store.record(&first, "progress", json!(1)).is_err());
        assert_eq!(store.stats("a", 2)["available"], 1);
        start(&store, &peer);
        assert!(store.next_ready("a").is_none());
        assert_eq!(store.stats("a", 2)["available"], 0);
        store.cancel(first);
        start(&store, &waiting);
    }

    #[test]
    fn shutdown_closes_pending_remote_cancellation_without_claiming_success() {
        let mut store = Store::default();
        let ctx = store.context("a", "u", Concurrency::Sequential);
        let remote = task(&mut store, &ctx.id, 1, 1);
        store.transition(&remote, Command::Submit).unwrap();
        start(&store, &remote);
        remote.remote_live.set(true);
        remote.remote_id.set("remote".into()).unwrap();
        store.cancel(remote.clone());
        assert_eq!(remote.cancel_status.get(), Some("pending"));
        assert_eq!(remote.status(), Status::Working);
        store.shutdown();
        assert_eq!(remote.status(), Status::Failed);
        assert_eq!(remote.cancel_status.get(), Some("unknown"));
        assert!(store.pending_cancels.borrow().is_empty());
    }

    #[test]
    fn sequential_follows_submission_order_and_keeps_its_turn_across_input() {
        let mut store = Store::default();
        let a = store.context("a", "u", Concurrency::Sequential);
        let b = store.context("a", "u", Concurrency::Sequential);
        let second = task(&mut store, &a.id, 100, 1);
        let first = task(&mut store, &a.id, 2, 1);
        let peer = task(&mut store, &b.id, 1, 1);
        for t in [&first, &second, &peer] {
            store.transition(t, Command::Submit).unwrap();
        }
        assert!(
            store
                .transition(&second, Command::Start(Default::default()))
                .is_err()
        );
        start(&store, &first);
        assert!(store.next_ready("a").is_none());
        store
            .transition(
                &first,
                Command::RequireInput(first.phase_id.get(), json!({"question":"where?"})),
            )
            .unwrap();
        assert_eq!(store.stats("a", 1)["waiting"], 1);
        start(&store, &peer);
        store.transition(&peer, Command::Pause).unwrap();
        assert!(store.next_ready("a").is_none());
        store
            .transition(
                &first,
                Command::Send(
                    inference::llm::Message::Text {
                        role: "user".into(),
                        content: "here".into(),
                    },
                    None,
                ),
            )
            .unwrap();
        start(&store, &first);
        assert!(first.finish(
            first.phase_id.get(),
            Ok(json!({"message":{"role":"assistant","content":"ok"},"finishReason":"stop"}))
        ));
        start(&store, &second);
        store.cancel(second);
        store.transition(&peer, Command::Resume).unwrap();
        start(&store, &peer);
    }

    #[test]
    fn parallel_respects_slots_and_nonpreemptive_priority() {
        let mut store = Store::default();
        let c = store.context("a", "u", Concurrency::Parallel);
        let first = task(&mut store, &c.id, 0, 2);
        let second = task(&mut store, &c.id, 1, 2);
        let third = task(&mut store, &c.id, 2, 2);
        store.transition(&first, Command::Submit).unwrap();
        store.transition(&second, Command::Submit).unwrap();
        store.queues.borrow_mut().get_mut("a").unwrap().accepted[0].queued_at -=
            Duration::from_secs(60);
        store.pause_agent("a", true);
        assert!(store.next_ready("a").is_none());
        store.pause_agent("a", false);
        start(&store, &first);
        assert_eq!(first.task.request.priority, 0);
        start(&store, &second);
        store.transition(&third, Command::Submit).unwrap();
        assert!(store.next_ready("a").is_none());
        assert_eq!(
            store.stats("a", 2),
            json!({"running":2,"queued":1,"waiting":0,"paused":0,"available":0})
        );
        store.cancel(first);
        start(&store, &third);
        assert_eq!(second.status(), Status::Working);
    }
}
