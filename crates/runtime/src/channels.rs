use crate::{Message, instance::InstanceId};
use channel::{Buffer, Channel, Closer, Operation, TrySendError, metrics::Metrics};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::sync::watch;

use serde::Deserialize;
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ChannelType {
    Message,
    Signal,
    Image,
    Tensor,
    Bytes,
}

impl ChannelType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Signal => "signal",
            Self::Image => "image",
            Self::Tensor => "tensor",
            Self::Bytes => "bytes",
        }
    }
}

pub struct ChannelConfig {
    pub kind: ChannelType,
    pub buffer: Buffer,
    pub publish: bool,
}

pub(crate) struct Incoming<T> {
    remaining: AtomicUsize,
    closer: Closer<InstanceId, T>,
}

/// A shared queue for ordinary channels. The runtime alone retires incoming routes.
#[derive(Clone)]
pub struct ChannelSender<T = Message> {
    pub(crate) channel: Arc<Channel<InstanceId, T>>,
    pub(crate) pipe_source: bool,
    pub(crate) incoming: Option<Arc<Incoming<T>>>,
}

impl<T> ChannelSender<T> {
    fn new(settings: &ChannelConfig, metrics: Metrics, pipe_source: bool, incoming: usize) -> Self {
        let queue = Channel::with_metrics(settings.buffer, metrics);
        let (channel, incoming) = if incoming == 0 {
            (Arc::new(queue), None)
        } else {
            let (channel, closer) = queue.into_managed();
            let routes = Incoming {
                remaining: AtomicUsize::new(incoming),
                closer,
            };
            (channel, Some(Arc::new(routes)))
        };
        Self {
            channel,
            pipe_source,
            incoming,
        }
    }

    pub fn send(&self, owner: InstanceId, item: T) -> Operation<()> {
        self.channel.send(owner, item)
    }

    pub fn try_send(&self, item: T) -> Result<(), TrySendError<T>> {
        self.channel.try_send(item)
    }

    pub async fn wait_writable(&self, stop: &mut watch::Receiver<bool>) -> bool {
        self.channel.wait_writable(stop).await
    }

    pub fn reader(&self) -> Option<&Arc<Channel<InstanceId, T>>> {
        (!self.pipe_source).then_some(&self.channel)
    }

    pub fn can_close(&self) -> bool {
        self.channel.can_close()
    }

    pub fn close(&self) -> crate::Result<()> {
        self.channel.close().map_err(|_| crate::Error::IncomingPipe)
    }

    pub(crate) fn finish_route(&self) {
        let routes = self.incoming.as_ref().expect("pipe destination");
        if routes.remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
            routes.closer.close();
        }
    }
}

#[derive(Clone)]
pub enum ChannelHandle {
    Message(ChannelSender<Message>),
    Image(ChannelSender<Arc<image::Image>>),
    Tensor(ChannelSender<tensor::Tensor>),
    Bytes(ChannelSender<Arc<Vec<u8>>>),
}

macro_rules! with_channel {
    ($handle:expr, |$ch:ident| $expr:expr) => {
        match $handle {
            $crate::ChannelHandle::Message($ch) => $expr,
            $crate::ChannelHandle::Image($ch) => $expr,
            $crate::ChannelHandle::Tensor($ch) => $expr,
            $crate::ChannelHandle::Bytes($ch) => $expr,
        }
    };
}
pub(crate) use with_channel;

impl ChannelHandle {
    pub(crate) fn new(
        settings: &ChannelConfig,
        metrics: Metrics,
        source: bool,
        incoming: usize,
    ) -> Self {
        match settings.kind {
            ChannelType::Message => {
                Self::Message(ChannelSender::new(settings, metrics, source, incoming))
            }
            ChannelType::Image => {
                Self::Image(ChannelSender::new(settings, metrics, source, incoming))
            }
            ChannelType::Tensor => {
                Self::Tensor(ChannelSender::new(settings, metrics, source, incoming))
            }
            ChannelType::Bytes => {
                Self::Bytes(ChannelSender::new(settings, metrics, source, incoming))
            }
            ChannelType::Signal => unreachable!("signal queues are scoped to a graph generation"),
        }
    }

    pub fn message(&self) -> Option<&ChannelSender> {
        if let Self::Message(sender) = self {
            Some(sender)
        } else {
            None
        }
    }

    pub fn kind(&self) -> ChannelType {
        match self {
            Self::Message(_) => ChannelType::Message,
            Self::Image(_) => ChannelType::Image,
            Self::Tensor(_) => ChannelType::Tensor,
            Self::Bytes(_) => ChannelType::Bytes,
        }
    }
}
