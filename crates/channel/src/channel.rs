use crate::{
    Pending, WaitError,
    metrics::{Direction, Metrics, Outcome},
};
use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    sync::{Arc, Mutex, OnceLock},
    time::Instant,
};
use tokio::sync::{Notify, mpsc, oneshot, watch};

#[derive(Clone, Copy, Debug)]
pub enum Buffer {
    Block(usize),
    DropOldest(NonZeroUsize),
}

/// Registration is synchronous. Keep a pending receiver alive to keep waiting.
#[must_use]
pub enum Operation<T> {
    Ready(T),
    Pending(Pending<T>),
    Closed,
}

#[derive(Debug, PartialEq, Eq)]
pub enum TrySendError<T> {
    Full(T),
    Closed(T),
}

impl<T> TrySendError<T> {
    pub fn into_inner(self) -> T {
        match self {
            Self::Full(value) | Self::Closed(value) => value,
        }
    }
}

struct Waiter<Id, S> {
    owner: Id,
    notify: S,
    since: Option<Instant>,
}

enum Reader<T> {
    One(oneshot::Sender<Option<T>>),
    Rendezvous(mpsc::Sender<Option<T>>),
}

impl<T> Reader<T> {
    fn is_closed(&self) -> bool {
        match self {
            Self::One(tx) => tx.is_closed(),
            Self::Rendezvous(tx) => tx.is_closed(),
        }
    }

    fn send(self, value: Option<T>) -> Result<(), Option<T>> {
        match self {
            Self::One(tx) => tx.send(value),
            Self::Rendezvous(tx) => tx.try_send(value).map_err(|err| err.into_inner()),
        }
    }
}

pub struct Channel<Id, T> {
    queue: Mutex<Queue<Id, T>>,
    managed: bool,
    // Channels used only through send/recv have no readiness observers to wake.
    readable: OnceLock<Notify>,
    writable: OnceLock<Notify>,
}

/// The only handle allowed to close a managed queue.
pub struct Closer<Id, T>(Arc<Channel<Id, T>>);

impl<Id: Eq, T> Closer<Id, T> {
    pub fn close(&self) {
        self.0.finish(false);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagedClose;

impl std::fmt::Display for ManagedClose {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("only the designated closer can close this channel")
    }
}

impl std::error::Error for ManagedClose {}

struct Queue<Id, T> {
    closed: bool,
    buffer: Buffer,
    on_loss: Option<fn(&T, &mut T)>,
    messages: VecDeque<T>,
    // Allocated only for buffered messages when residence is enabled.
    entered: VecDeque<Instant>,
    readers: VecDeque<Waiter<Id, Reader<T>>>,
    writers: VecDeque<(Waiter<Id, oneshot::Sender<Option<()>>>, T)>,
    dropped: u64,
    metrics: Metrics,
}

impl<Id: Eq, T> Channel<Id, T> {
    pub fn new(buffer: Buffer) -> Self {
        Self::with_metrics(buffer, Metrics::default())
    }

    pub fn with_metrics(buffer: Buffer, metrics: Metrics) -> Self {
        Self {
            queue: Mutex::new(Queue::new(buffer, metrics)),
            managed: false,
            readable: OnceLock::new(),
            writable: OnceLock::new(),
        }
    }

    /// Propagate an evicted item's loss to the next surviving item in this queue.
    pub fn with_loss_handler(mut self, on_loss: fn(&T, &mut T)) -> Self {
        self.queue.get_mut().unwrap().on_loss = Some(on_loss);
        self
    }

    pub fn is_blocking(&self) -> bool {
        matches!(self.queue.lock().unwrap().buffer, Buffer::Block(_))
    }

    pub async fn closed(&self) {
        loop {
            let changed = self.read_activity();
            if self.queue.lock().unwrap().closed {
                return;
            }
            changed.await;
        }
    }

    pub fn is_rendezvous(&self) -> bool {
        matches!(self.queue.lock().unwrap().buffer, Buffer::Block(0))
    }

    pub fn dropped(&self) -> u64 {
        self.queue.lock().unwrap().dropped
    }

    /// Reserve closure before sharing the queue with its readers and writers.
    pub fn into_managed(mut self) -> (Arc<Self>, Closer<Id, T>) {
        self.managed = true;
        let channel = Arc::new(self);
        (channel.clone(), Closer(channel))
    }

    pub fn can_close(&self) -> bool {
        !self.managed
    }

    /// Stop accepting writes. Items committed before this lock was taken remain readable.
    pub fn close(&self) -> Result<(), ManagedClose> {
        if self.managed {
            return Err(ManagedClose);
        }
        self.finish(false);
        Ok(())
    }

    /// Stop writes and release the buffered items of an aborted stream generation atomically.
    pub fn close_and_discard(&self) -> Result<(), ManagedClose> {
        if self.managed {
            return Err(ManagedClose);
        }
        self.finish(true);
        Ok(())
    }

    fn finish(&self, discard: bool) {
        let mut queue = self.queue.lock().unwrap();
        if queue.closed {
            return;
        }
        queue.closed = true;
        if discard {
            if let Some(m) = &queue.metrics.buffer {
                m.depth.sub(queue.messages.len() as i64);
            }
            queue.messages.clear();
            queue.entered.clear();
        }
        while let Some(reader) = queue.readers.pop_front() {
            let outcome = if reader.notify.send(None).is_ok() {
                Outcome::Closed
            } else {
                Outcome::Cancelled
            };
            queue
                .metrics
                .finished(Direction::Recv, reader.since, outcome);
        }
        while let Some((writer, _)) = queue.writers.pop_front() {
            let outcome = if writer.notify.send(None).is_ok() {
                Outcome::Closed
            } else {
                Outcome::Cancelled
            };
            queue
                .metrics
                .finished(Direction::Send, writer.since, outcome);
        }
        drop(queue);
        for notify in [&self.readable, &self.writable]
            .into_iter()
            .filter_map(OnceLock::get)
        {
            notify.notify_waiters();
        }
    }

    pub fn try_send(&self, message: T) -> Result<(), TrySendError<T>> {
        let mut queue = self.queue.lock().unwrap();
        if queue.closed {
            return Err(TrySendError::Closed(message));
        }
        let result = queue.try_send(message).map_err(TrySendError::Full);
        drop(queue);
        if result.is_ok()
            && let Some(readable) = self.readable.get()
        {
            readable.notify_waiters();
        }
        result
    }

    pub fn send(&self, owner: Id, message: T) -> Operation<()> {
        let op = self.queue.lock().unwrap().send(owner, message);
        if let Some(readable) = self.readable.get() {
            readable.notify_waiters();
        }
        op
    }

    pub fn try_recv(&self) -> Result<Option<T>, WaitError> {
        let mut queue = self.queue.lock().unwrap();
        let message = queue.try_recv();
        if message.is_none() && queue.closed {
            return Err(WaitError::Closed);
        }
        drop(queue);
        if message.is_some()
            && let Some(writable) = self.writable.get()
        {
            writable.notify_waiters();
        }
        Ok(message)
    }

    pub fn recv(&self, owner: Id) -> Operation<T> {
        let op = self.queue.lock().unwrap().recv(owner);
        if let Some(writable) = self.writable.get() {
            writable.notify_waiters();
        }
        op
    }

    pub fn cancel(&self, owner: &Id) {
        self.queue.lock().unwrap().cancel(owner);
    }

    /// Subscribe before inspecting a registered rendezvous receiver. Direct handoffs also wake it.
    pub fn read_activity(&self) -> impl Future<Output = ()> + '_ {
        self.readable.get_or_init(Notify::new).notified()
    }

    /// Observes readable data without consuming it. Returns false on stop or disconnect.
    pub async fn wait_readable(&self, stop: &mut watch::Receiver<bool>) -> bool {
        self.wait_ready(stop, &self.readable, |queue| {
            !queue.messages.is_empty()
                || queue
                    .writers
                    .iter()
                    .any(|(writer, _)| !writer.notify.is_closed())
        })
        .await
    }

    /// Observes space or a waiting receiver without reserving it. Retry try_send after waking.
    pub async fn wait_writable(&self, stop: &mut watch::Receiver<bool>) -> bool {
        self.wait_ready(stop, &self.writable, |queue| {
            !queue.closed
                && match queue.buffer {
                    Buffer::DropOldest(_) => true,
                    Buffer::Block(0) => queue
                        .readers
                        .iter()
                        .any(|reader| !reader.notify.is_closed()),
                    Buffer::Block(capacity) => queue.messages.len() < capacity,
                }
        })
        .await
    }

    async fn wait_ready(
        &self,
        stop: &mut watch::Receiver<bool>,
        notify: &OnceLock<Notify>,
        ready: fn(&Queue<Id, T>) -> bool,
    ) -> bool {
        let notify = notify.get_or_init(Notify::new);
        loop {
            // Subscribe before checking so a concurrent transition cannot be missed.
            let changed = notify.notified();
            if *stop.borrow() || stop.has_changed().is_err() {
                return false;
            }
            {
                let queue = self.queue.lock().unwrap();
                if ready(&queue) {
                    return true;
                }
                if queue.closed {
                    return false;
                }
            }
            tokio::select! {
                biased;
                _ = stop.wait_for(|stopped| *stopped) => return false,
                () = changed => {}
            }
        }
    }
}

impl<Id: Eq, T> Queue<Id, T> {
    fn new(buffer: Buffer, metrics: Metrics) -> Self {
        if let Some(m) = &metrics.buffer {
            let capacity = match buffer {
                Buffer::Block(n) => n,
                Buffer::DropOldest(n) => n.get(),
            };
            m.capacity.set(capacity as f64);
        }
        Self {
            buffer,
            closed: false,
            metrics,
            on_loss: None,
            messages: VecDeque::new(),
            entered: VecDeque::new(),
            readers: VecDeque::new(),
            writers: VecDeque::new(),
            dropped: 0,
        }
    }

    fn enqueue(&mut self, message: T) {
        self.messages.push_back(message);
        if self.metrics.residence.is_some() {
            self.entered.push_back(Instant::now());
        }
        if let Some(m) = &self.metrics.buffer {
            m.depth.inc();
        }
        if let Some(m) = &self.metrics.traffic {
            m.accepted.inc();
        }
    }

    fn dequeue(&mut self, dropped: bool) -> Option<T> {
        let message = self.messages.pop_front()?;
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
            m.depth.dec();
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

    fn try_send(&mut self, mut message: T) -> Result<(), T> {
        while let Some(reader) = self.readers.pop_front() {
            let sent = reader.notify.send(Some(message));
            self.metrics.finished(
                Direction::Recv,
                reader.since,
                if sent.is_ok() {
                    Outcome::Ready
                } else {
                    Outcome::Cancelled
                },
            );
            match sent {
                Ok(()) => {
                    self.metrics.handoff();
                    return Ok(());
                }
                Err(undelivered) => message = undelivered.expect("sent an item"),
            }
        }
        match self.buffer {
            Buffer::Block(capacity) if self.messages.len() == capacity => return Err(message),
            Buffer::DropOldest(capacity) if self.messages.len() == capacity.get() => {
                let evicted = self.dequeue(true).expect("full drop queue");
                if let Some(mark) = self.on_loss {
                    mark(&evicted, self.messages.front_mut().unwrap_or(&mut message));
                }
            }
            _ => {}
        }
        self.enqueue(message);
        Ok(())
    }

    fn send(&mut self, owner: Id, message: T) -> Operation<()> {
        if self.closed {
            return Operation::Closed;
        }
        let Err(message) = self.try_send(message) else {
            return Operation::Ready(());
        };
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
        Operation::Pending(Pending::One(wait))
    }

    fn try_recv(&mut self) -> Option<T> {
        let head = self.dequeue(false);
        while let Some((writer, message)) = self.writers.pop_front() {
            let ready = writer.notify.send(Some(())).is_ok();
            self.metrics.finished(
                Direction::Send,
                writer.since,
                if ready {
                    Outcome::Ready
                } else {
                    Outcome::Cancelled
                },
            );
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

    fn recv(&mut self, owner: Id) -> Operation<T> {
        if let Some(message) = self.try_recv() {
            return Operation::Ready(message);
        }
        if self.closed {
            return Operation::Closed;
        }
        let (notify, wait) = if matches!(self.buffer, Buffer::Block(0)) {
            let (tx, rx) = mpsc::channel(1);
            (Reader::Rendezvous(tx), Pending::Rendezvous(rx))
        } else {
            let (tx, rx) = oneshot::channel();
            (Reader::One(tx), Pending::One(rx))
        };
        let since = self.metrics.waiting(Direction::Recv);
        self.readers.push_back(Waiter {
            owner,
            notify,
            since,
        });
        Operation::Pending(wait)
    }

    fn reserve_rendezvous(&mut self) -> Option<mpsc::OwnedPermit<Option<T>>> {
        while let Some(reader) = self.readers.front() {
            let Reader::Rendezvous(sender) = &reader.notify else {
                unreachable!("rendezvous reader on a zero-capacity queue")
            };
            // The queue lock excludes other reservations, but the receiver can close independently.
            if let Ok(permit) = sender.clone().try_reserve_owned() {
                return Some(permit);
            }
            let closed = self.readers.pop_front().unwrap();
            self.metrics
                .finished(Direction::Recv, closed.since, Outcome::Cancelled);
        }
        None
    }

    fn cancel(&mut self, owner: &Id) {
        self.readers.retain(|reader| {
            if &reader.owner == owner {
                self.metrics
                    .finished(Direction::Recv, reader.since, Outcome::Cancelled);
                return false;
            }
            true
        });
        self.writers.retain(|(writer, _)| {
            if &writer.owner == owner {
                self.metrics
                    .finished(Direction::Send, writer.since, Outcome::Cancelled);
                return false;
            }
            true
        });
    }
}
impl<Id, T> Drop for Queue<Id, T> {
    fn drop(&mut self) {
        if let Some(m) = &self.metrics.buffer {
            m.depth.sub(self.messages.len() as i64);
        }
        if self.metrics.pending.is_some() || self.metrics.wait.is_some() {
            for reader in &self.readers {
                self.metrics
                    .finished(Direction::Recv, reader.since, Outcome::Cancelled);
            }
            for (writer, _) in &self.writers {
                self.metrics
                    .finished(Direction::Send, writer.since, Outcome::Cancelled);
            }
        }
    }
}

/// Atomically publishes one shared item in all destinations.
pub struct Fanout<Id, T> {
    destinations: Vec<Arc<Channel<Id, T>>>,
}

impl<Id: Eq, T: Clone> Fanout<Id, T> {
    /// Destinations must be nonempty and distinct.
    pub fn new(mut destinations: Vec<Arc<Channel<Id, T>>>) -> Option<Self> {
        // Overlapping routes must acquire their queue locks in the same order.
        destinations.sort_unstable_by_key(Arc::as_ptr);
        if destinations.is_empty()
            || destinations
                .windows(2)
                .any(|pair| Arc::ptr_eq(&pair[0], &pair[1]))
        {
            return None;
        }
        Some(Self { destinations })
    }

    /// On backpressure returns a destination whose readiness the caller can await.
    pub fn try_send(&self, message: &T) -> Result<(), TrySendError<&Channel<Id, T>>> {
        if let [only] = self.destinations.as_slice() {
            return only.try_send(message.clone()).map_err(|err| match err {
                TrySendError::Full(_) => TrySendError::Full(only.as_ref()),
                TrySendError::Closed(_) => TrySendError::Closed(only.as_ref()),
            });
        }
        let mut reservations = Vec::with_capacity(self.destinations.len());
        let mut blocked = None;
        for channel in &self.destinations {
            let mut queue = channel.queue.lock().unwrap();
            if queue.closed {
                return Err(TrySendError::Closed(channel));
            }
            let slot = match queue.buffer {
                Buffer::Block(0) => {
                    let slot = queue.reserve_rendezvous();
                    if slot.is_none() {
                        blocked = Some(channel.as_ref());
                    }
                    slot
                }
                Buffer::Block(capacity) if queue.messages.len() == capacity => {
                    blocked = Some(channel.as_ref());
                    None
                }
                _ => None,
            };
            // On rollback the permit must drop before the queue unlocks for another sender.
            reservations.push((slot, queue));
        }
        if let Some(ch) = blocked {
            return Err(TrySendError::Full(ch));
        }
        for (slot, queue) in &mut reservations {
            if let Some(permit) = slot.take() {
                let reader = queue.readers.pop_front().unwrap();
                permit.send(Some(message.clone()));
                queue
                    .metrics
                    .finished(Direction::Recv, reader.since, Outcome::Ready);
                queue.metrics.handoff();
            } else {
                assert!(
                    queue.try_send(message.clone()).is_ok(),
                    "reserved queue space"
                );
            }
        }
        drop(reservations);
        for channel in &self.destinations {
            if let Some(readable) = channel.readable.get() {
                readable.notify_waiters();
            }
        }
        Ok(())
    }
}
