use crate::Message;
use std::{collections::VecDeque, num::NonZeroUsize};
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

struct Writer<Id, T> {
    owner: Id,
    message: T,
    accepted: oneshot::Sender<()>,
}

pub struct Channel<Id, T = Message> {
    buffer: Buffer,
    queue: VecDeque<T>,
    readers: VecDeque<(Id, oneshot::Sender<T>)>,
    writers: VecDeque<Writer<Id, T>>,
    dropped: u64,
}

impl<Id: Eq, T> Channel<Id, T> {
    pub fn new(buffer: Buffer) -> Self {
        Self {
            buffer,
            queue: VecDeque::new(),
            readers: VecDeque::new(),
            writers: VecDeque::new(),
            dropped: 0,
        }
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn send(&mut self, owner: Id, mut message: T) -> Operation<()> {
        while let Some((_, reader)) = self.readers.pop_front() {
            match reader.send(message) {
                Ok(()) => return Operation::Ready(()),
                Err(undelivered) => message = undelivered,
            }
        }
        match self.buffer {
            Buffer::Block(capacity) if self.queue.len() == capacity => {
                let (accepted, wait) = oneshot::channel();
                self.writers.push_back(Writer {
                    owner,
                    message,
                    accepted,
                });
                return Operation::Pending(wait);
            }
            Buffer::DropOldest(capacity) if self.queue.len() == capacity.get() => {
                self.queue.pop_front();
                self.dropped += 1;
            }
            _ => {}
        }
        self.queue.push_back(message);
        Operation::Ready(())
    }

    pub fn try_recv(&mut self) -> Option<T> {
        let head = self.queue.pop_front();
        while let Some(writer) = self.writers.pop_front() {
            if writer.accepted.send(()).is_ok() {
                if head.is_some() {
                    self.queue.push_back(writer.message);
                    return head;
                }
                return Some(writer.message);
            }
        }
        head
    }

    pub fn recv(&mut self, owner: Id) -> Operation<T> {
        if let Some(message) = self.try_recv() {
            return Operation::Ready(message);
        }
        let (reader, wait) = oneshot::channel();
        self.readers.push_back((owner, reader));
        Operation::Pending(wait)
    }

    pub fn cancel(&mut self, owner: &Id) {
        self.readers.retain(|(id, _)| id != owner);
        self.writers.retain(|writer| &writer.owner != owner);
    }
}
