use crate::{
    Message,
    metrics::{Direction, Metrics},
};
use std::{collections::VecDeque, num::NonZeroUsize, time::Instant};
use tokio::sync::oneshot;

#[derive(Clone, Copy, Debug)]
pub enum Buffer {
    Block(usize),
    DropOldest(NonZeroUsize),
}

/// Registration is synchronous. Keep a pending receiver alive to keep waiting.
#[must_use]
pub enum Operation<T> {
    Ready(T),
    Pending(oneshot::Receiver<T>),
}

struct Waiter<Id, T> {
    owner: Id,
    notify: oneshot::Sender<T>,
    since: Option<Instant>,
}

pub struct Channel<Id, T = Message> {
    buffer: Buffer,
    queue: VecDeque<T>,
    // Allocated only for buffered messages when residence is enabled.
    entered: VecDeque<Instant>,
    readers: VecDeque<Waiter<Id, T>>,
    writers: VecDeque<(Waiter<Id, ()>, T)>,
    dropped: u64,
    metrics: Metrics,
}

impl<Id: Eq, T> Channel<Id, T> {
    pub fn new(buffer: Buffer) -> Self {
        Self::with_metrics(buffer, Metrics::default())
    }

    pub fn with_metrics(buffer: Buffer, metrics: Metrics) -> Self {
        if let Some(m) = &metrics.buffer {
            let capacity = match buffer {
                Buffer::Block(n) => n,
                Buffer::DropOldest(n) => n.get(),
            };
            m.capacity.set(capacity as f64);
        }
        Self {
            buffer,
            metrics,
            queue: VecDeque::new(),
            entered: VecDeque::new(),
            readers: VecDeque::new(),
            writers: VecDeque::new(),
            dropped: 0,
        }
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    fn enqueue(&mut self, message: T) {
        self.queue.push_back(message);
        if self.metrics.residence.is_some() {
            self.entered.push_back(Instant::now());
        }
        if let Some(m) = &self.metrics.buffer {
            m.depth.set(self.queue.len() as i64);
        }
        if let Some(m) = &self.metrics.traffic {
            m.accepted.inc();
        }
    }

    fn dequeue(&mut self, dropped: bool) -> Option<T> {
        let message = self.queue.pop_front()?;
        if let Some(residence) = &self.metrics.residence {
            let elapsed = self
                .entered
                .pop_front()
                .expect("timestamp for each queued message")
                .elapsed()
                .as_secs_f64();
            residence
                .with_label_values(&[if dropped { "dropped" } else { "delivered" }])
                .observe(elapsed);
        }
        if let Some(m) = &self.metrics.buffer {
            m.depth.set(self.queue.len() as i64);
        }
        if dropped {
            self.dropped += 1;
            if let Some(m) = &self.metrics.buffer {
                m.dropped.inc();
            }
        } else if let Some(m) = &self.metrics.traffic {
            m.delivered.inc();
        }
        Some(message)
    }

    pub fn send(&mut self, owner: Id, mut message: T) -> Operation<()> {
        while let Some(reader) = self.readers.pop_front() {
            let sent = reader.notify.send(message);
            self.metrics
                .finished(Direction::Recv, reader.since, sent.is_ok());
            match sent {
                Ok(()) => {
                    self.metrics.handoff();
                    return Operation::Ready(());
                }
                Err(undelivered) => message = undelivered,
            }
        }
        match self.buffer {
            Buffer::Block(capacity) if self.queue.len() == capacity => {
                let (notify, wait) = oneshot::channel();
                let since = self.metrics.waiting(Direction::Send);
                self.writers.push_back((
                    Waiter {
                        owner,
                        notify,
                        since,
                    },
                    message,
                ));
                return Operation::Pending(wait);
            }
            Buffer::DropOldest(capacity) if self.queue.len() == capacity.get() => {
                self.dequeue(true);
            }
            _ => {}
        }
        self.enqueue(message);
        Operation::Ready(())
    }

    pub fn try_recv(&mut self) -> Option<T> {
        let head = self.dequeue(false);
        while let Some((writer, message)) = self.writers.pop_front() {
            let ready = writer.notify.send(()).is_ok();
            self.metrics.finished(Direction::Send, writer.since, ready);
            if ready {
                if head.is_some() {
                    self.enqueue(message);
                    return head;
                }
                self.metrics.handoff();
                return Some(message);
            }
        }
        head
    }

    pub fn recv(&mut self, owner: Id) -> Operation<T> {
        if let Some(message) = self.try_recv() {
            return Operation::Ready(message);
        }
        let (notify, wait) = oneshot::channel();
        let since = self.metrics.waiting(Direction::Recv);
        self.readers.push_back(Waiter {
            owner,
            notify,
            since,
        });
        Operation::Pending(wait)
    }

    pub fn cancel(&mut self, owner: &Id) {
        self.readers.retain(|reader| {
            if &reader.owner == owner {
                self.metrics.finished(Direction::Recv, reader.since, false);
                return false;
            }
            true
        });
        self.writers.retain(|(writer, _)| {
            if &writer.owner == owner {
                self.metrics.finished(Direction::Send, writer.since, false);
                return false;
            }
            true
        });
    }
}
impl<Id, T> Drop for Channel<Id, T> {
    fn drop(&mut self) {
        if self.metrics.pending.is_some() || self.metrics.wait.is_some() {
            for reader in &self.readers {
                self.metrics.finished(Direction::Recv, reader.since, false);
            }
            for (writer, _) in &self.writers {
                self.metrics.finished(Direction::Send, writer.since, false);
            }
        }
    }
}
