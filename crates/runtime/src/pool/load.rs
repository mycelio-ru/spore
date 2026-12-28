use std::{
    future::poll_fn,
    sync::{Arc, Mutex},
    task::{Context, Wake, Waker},
    time::{Duration, Instant},
};

const WINDOW: Duration = Duration::from_millis(100);
const QUEUED_COST: usize = 10;

pub(super) struct Load {
    pending: usize,
    ready: usize,
    running: bool,
    updated: Instant,
    busy: f64,
    delay: Duration,
    started: Instant,
}

impl Load {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            pending: 0,
            ready: 0,
            running: false,
            updated: now,
            busy: 0.0,
            delay: Duration::ZERO,
            started: now,
        }
    }

    // Also account for the current poll while a long synchronous call holds the worker.
    fn busy_at(&self, now: Instant) -> f64 {
        let fraction = now
            .saturating_duration_since(self.updated)
            .min(WINDOW)
            .div_duration_f64(WINDOW);
        let target = if self.running { 1.0 } else { 0.0 };
        self.busy + (target - self.busy) * fraction
    }

    fn set_running(&mut self, now: Instant, running: bool) {
        self.busy = self.busy_at(now);
        self.updated = now;
        self.running = running;
    }

    pub fn score(&self, now: Instant) -> usize {
        let delay = if now.saturating_duration_since(self.started) < WINDOW {
            self.delay.min(WINDOW).as_millis() as usize
        } else {
            0
        };
        let queued = self.pending + self.ready + usize::from(self.running);
        queued * QUEUED_COST + (self.busy_at(now) * 100.0) as usize + delay
    }
}

enum State {
    Assigned(Instant),
    Waiting(Waker),
    Ready,
    Done,
}

struct Signal {
    load: Arc<Mutex<Load>>,
    state: Mutex<State>,
}

impl Wake for Signal {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        let parent = {
            let mut state = self.state.lock().unwrap();
            let State::Waiting(waker) = &*state else {
                return;
            };
            let parent = waker.clone();
            *state = State::Ready;
            self.load.lock().unwrap().ready += 1;
            parent
        };
        parent.wake();
    }
}

// One ticket follows a launch from queue reservation to the last worker poll.
pub(super) struct Ticket(Arc<Signal>);

impl Ticket {
    pub fn new(load: &Arc<Mutex<Load>>, now: Instant) -> Self {
        load.lock().unwrap().pending += 1;
        Self(Arc::new(Signal {
            load: load.clone(),
            state: Mutex::new(State::Assigned(now)),
        }))
    }

    pub async fn run(self, work: impl Future<Output = ()>) {
        let waker = Waker::from(self.0.clone());
        let mut work = std::pin::pin!(work);
        poll_fn(|cx| {
            let now = Instant::now();
            {
                let mut state = self.0.state.lock().unwrap();
                let mut load = self.0.load.lock().unwrap();
                match &*state {
                    State::Assigned(at) => {
                        load.pending -= 1;
                        load.started = now;
                        load.delay = now.duration_since(*at);
                    }
                    State::Ready => load.ready -= 1,
                    State::Waiting(_) => {}
                    State::Done => unreachable!(),
                }
                *state = State::Waiting(cx.waker().clone());
                load.set_running(now, true);
            }
            let result = work.as_mut().poll(&mut Context::from_waker(&waker));
            self.0
                .load
                .lock()
                .unwrap()
                .set_running(Instant::now(), false);
            result
        })
        .await
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let state = std::mem::replace(&mut *self.0.state.lock().unwrap(), State::Done);
        match state {
            State::Assigned(_) => self.0.load.lock().unwrap().pending -= 1,
            State::Ready => self.0.load.lock().unwrap().ready -= 1,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, task::Poll};

    #[test]
    fn busy_time_and_launch_delay_expire_without_a_timer() {
        let mut load = Load::new();
        let start = load.updated;
        load.delay = Duration::from_millis(12);
        assert_eq!(load.score(start), 12);
        load.set_running(start, true);
        let half = start + WINDOW / 2;
        assert_eq!(load.score(half), QUEUED_COST + 50 + 12);
        load.set_running(half, false);
        assert_eq!(load.score(start + WINDOW), 25);
        assert_eq!(load.score(half + WINDOW), 0);
    }

    #[tokio::test]
    async fn waiting_and_late_wakes_do_not_inflate_the_ready_queue() {
        let load = Arc::new(Mutex::new(Load::new()));
        let assigned = Instant::now();
        let ticket = Ticket::new(&load, assigned);
        assert_eq!(load.lock().unwrap().pending, 1);
        let signal = RefCell::new(None);
        let mut task = Box::pin(ticket.run(poll_fn(|cx| {
            signal.replace(Some(cx.waker().clone()));
            Poll::Pending
        })));
        assert!(futures_util::poll!(&mut task).is_pending());
        let waker = signal.take().unwrap();
        assert_eq!(load.lock().unwrap().pending, 0);
        assert_eq!(load.lock().unwrap().ready, 0);
        waker.wake_by_ref();
        waker.wake_by_ref();
        assert_eq!(load.lock().unwrap().ready, 1);
        assert!(futures_util::poll!(&mut task).is_pending());
        assert_eq!(load.lock().unwrap().ready, 0);
        waker.wake_by_ref();
        drop(task);
        waker.wake();
        assert_eq!(load.lock().unwrap().ready, 0);
    }
}
