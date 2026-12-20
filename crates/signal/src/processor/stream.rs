use crate::stream::{BlockPool, StreamBlock, WriteBlock};
use channel::{Channel, Operation};
use signal_processor_abi::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

/// Each pending read has its own identity, even within the same JS instance.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct ReadId(u64);

impl ReadId {
    pub fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .expect("exhausted signal read IDs"),
        )
    }
}

pub type StreamQueue = Channel<ReadId, Arc<StreamBlock>>;

/// A single bound channel generation. The producer owns its pool and closes it after its final send.
pub struct Stream {
    pub pool: Arc<BlockPool>,
    pub generation: u64,
    pub(crate) center_hz: Option<f64>,
    pub(crate) channel: Arc<StreamQueue>,
    pub(super) state: watch::Sender<SporeStatus>,
}

impl Stream {
    pub fn new(
        channel: Arc<StreamQueue>,
        pool: Arc<BlockPool>,
        generation: u64,
        center_hz: Option<f64>,
    ) -> anyhow::Result<Arc<Self>> {
        anyhow::ensure!(channel.can_close(), "stream must control queue closure");
        anyhow::ensure!(
            center_hz.is_none_or(|hz| hz.is_finite() && pool.mode().kind() == Some(SPORE_IQ)),
            "center frequency requires an I/Q stream and a finite value"
        );
        Ok(Arc::new(Self {
            channel,
            pool,
            generation,
            center_hz,
            state: watch::Sender::new(SPORE_OK),
        }))
    }

    fn accepts(&self, info: &SporeBlockInfo) -> bool {
        info.generation == self.generation
            && info.mode.same_actual_mode(&self.pool.mode())
            && (info.flags & SPORE_HAS_CENTER_HZ != 0).then_some(info.center_hz) == self.center_hz
    }

    /// Stamp immutable generation metadata at the producer boundary, including autonomous outputs.
    pub fn finish(
        &self,
        buffer: WriteBlock,
        mut info: SporeBlockInfo,
    ) -> Result<StreamBlock, (WriteBlock, SporeStatus)> {
        if info.flags & SPORE_HAS_CENTER_HZ != 0 && Some(info.center_hz) != self.center_hz {
            return Err((buffer, SPORE_INVALID_CONFIG));
        }
        info.generation = self.generation;
        if let Some(hz) = self.center_hz {
            info.flags |= SPORE_HAS_CENTER_HZ;
            info.center_hz = hz;
        }
        buffer.finish(info)
    }

    pub fn try_publish(&self, block: &Arc<StreamBlock>) -> SporeStatus {
        if !self.accepts(&block.info()) {
            return SPORE_INCOMPATIBLE_FORMAT;
        }
        // Keep close ordered after every publish that observed an open stream.
        let state = self.state.borrow();
        if *state != SPORE_OK {
            return *state;
        }
        match self.channel.try_send(block.clone()) {
            Ok(()) => SPORE_OK,
            Err(channel::TrySendError::Full(_)) => SPORE_WOULD_BLOCK,
            Err(channel::TrySendError::Closed(_)) => SPORE_EOF,
        }
    }

    fn terminal_status(&self) -> SporeStatus {
        match *self.state.borrow() {
            SPORE_OK => SPORE_EOF,
            status => status,
        }
    }

    /// Wait for the producer to close or abort this generation; queued blocks can still remain at EOF.
    pub async fn wait_closed(&self) -> SporeStatus {
        *self
            .state
            .subscribe()
            .wait_for(|state| *state != SPORE_OK)
            .await
            .expect("stream owns sender")
    }

    pub(crate) fn try_recv(&self) -> Result<Option<Arc<StreamBlock>>, SporeStatus> {
        let state = *self.state.borrow();
        if !matches!(state, SPORE_OK | SPORE_EOF) {
            return Err(state);
        }
        self.channel.try_recv().map_err(|_| self.terminal_status())
    }

    pub(crate) async fn recv(&self) -> Result<Arc<StreamBlock>, SporeStatus> {
        let owner = ReadId::next();
        let rx = match self.channel.recv(owner) {
            Operation::Ready(m) => return Ok(m),
            Operation::Closed => return Err(self.terminal_status()),
            Operation::Pending(rx) => rx,
        };
        // One owner per pending read; dropping a JS job or a pipe unregisters exactly that read.
        struct Registration<'a>(&'a StreamQueue, ReadId);
        impl Drop for Registration<'_> {
            fn drop(&mut self) {
                self.0.cancel(&self.1);
            }
        }
        let _registration = Registration(&self.channel, owner);
        rx.await.map_err(|e| match e {
            channel::WaitError::Closed => self.terminal_status(),
            channel::WaitError::Cancelled => SPORE_CANCELLED,
        })
    }

    pub(crate) fn is_closed(&self) -> bool {
        *self.state.borrow() != SPORE_OK
    }

    pub fn close(&self) {
        self.end(SPORE_EOF);
    }

    pub(crate) fn end(&self, status: SporeStatus) {
        self.state.send_if_modified(|state| {
            if *state != SPORE_OK {
                return false;
            }
            *state = status;
            if status == SPORE_EOF {
                self.channel.close()
            } else {
                self.channel.close_and_discard()
            }
            .expect("stream controls queue closure");
            true
        });
    }
}

pub(super) struct Input {
    pub stream: Arc<Stream>,
    owner: ReadId,
    rendezvous: bool,
    handoff: Mutex<Option<Operation<Arc<StreamBlock>>>>,
}

impl Input {
    pub fn new(stream: Arc<Stream>) -> Self {
        Self {
            owner: ReadId::next(),
            rendezvous: stream.channel.is_rendezvous(),
            stream,
            handoff: Mutex::new(None),
        }
    }

    fn handoff_ready(slot: &mut Operation<Arc<StreamBlock>>) -> bool {
        if let Operation::Pending(receiver) = slot {
            *slot = match receiver.try_recv() {
                Ok(message) => Operation::Ready(message),
                Err(channel::TryRecvError::Empty) => return false,
                Err(_) => Operation::Closed,
            };
        }
        true
    }

    pub fn read(&self) -> Result<Arc<StreamBlock>, SporeStatus> {
        let state = *self.stream.state.borrow();
        if state != SPORE_OK && state != SPORE_EOF {
            return Err(state);
        }
        let message = if self.rendezvous {
            let mut slot = self.handoff.lock().unwrap();
            if let Some(op) = slot.as_mut() {
                if Self::handoff_ready(op) {
                    let Some(Operation::Ready(message)) = slot.take() else {
                        return Err(self.stream.terminal_status());
                    };
                    Some(message)
                } else {
                    None
                }
            } else {
                self.stream.try_recv()?
            }
        } else {
            self.stream.try_recv()?
        };
        let block = message.ok_or(if state == SPORE_EOF {
            SPORE_EOF
        } else {
            SPORE_WOULD_BLOCK
        })?;
        let info = block.info();
        if !self.stream.accepts(&info) {
            return Err(SPORE_INCOMPATIBLE_FORMAT);
        }
        Ok(block)
    }

    pub async fn wait(&self, stop: &mut watch::Receiver<bool>) {
        if self.rendezvous {
            loop {
                // Register one real reader even when multiple workers watch this port.
                let activity = self.stream.channel.read_activity();
                {
                    let mut slot = self.handoff.lock().unwrap();
                    let op = slot.get_or_insert_with(|| self.stream.channel.recv(self.owner));
                    if Self::handoff_ready(op) {
                        return;
                    }
                }
                activity.await;
            }
        } else {
            self.stream.channel.wait_readable(stop).await;
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        if self.rendezvous {
            self.stream.channel.cancel(&self.owner);
        }
    }
}

#[test]
fn cancelling_one_read_keeps_the_other_registered() {
    let mode = SporeMode {
        format: SPORE_FMT_F32,
        channels: 1,
        sample_rate_hz: 48_000.,
        layout: SPORE_LAYOUT_INTERLEAVED,
        scale: SPORE_SCALE_ANY,
        zero_code: 0.,
        full_scale: 0.,
    };
    let queue = Arc::new(StreamQueue::new(channel::Buffer::Block(0)));
    let stream = Stream::new(queue, BlockPool::new(mode, 1, 1).unwrap(), 1, None).unwrap();
    futures_lite::future::block_on(async {
        let mut a = Box::pin(stream.recv());
        let mut b = Box::pin(stream.recv());
        assert!(futures_util::poll!(&mut a).is_pending());
        assert!(futures_util::poll!(&mut b).is_pending());
        drop(a);
        assert!(futures_util::poll!(&mut b).is_pending());
        stream.close();
        assert_eq!(b.await.unwrap_err(), SPORE_EOF);
    });
}
