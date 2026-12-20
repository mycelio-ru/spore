use crate::{ChannelHandle, ChannelSender, instance::InstanceId};
use channel::{Channel, Fanout, Operation, TrySendError, WaitError};
use std::sync::Arc;
use tokio::sync::watch;

struct Pipe<T> {
    source: Arc<Channel<InstanceId, T>>,
    owner: InstanceId,
}

impl<T> Drop for Pipe<T> {
    fn drop(&mut self) {
        self.source.cancel(&self.owner);
    }
}

async fn forward<T: Clone>(
    source: &ChannelSender<T>,
    targets: Vec<&ChannelSender<T>>,
    mut stop: watch::Receiver<bool>,
) {
    let pipe = Pipe {
        source: source.channel.clone(),
        owner: InstanceId::next(),
    };
    let destinations = Fanout::new(targets.iter().map(|t| t.channel.clone()).collect())
        .expect("validated pipe destinations");
    while !*stop.borrow() {
        let item = match pipe.source.recv(pipe.owner) {
            Operation::Ready(item) => item,
            Operation::Pending(reader) => match reader.await {
                Ok(item) => item,
                Err(WaitError::Closed) => break,
                Err(WaitError::Cancelled) => return,
            },
            Operation::Closed => break,
        };
        while let Err(error) = destinations.try_send(&item) {
            let TrySendError::Full(blocked) = error else {
                return;
            };
            if !blocked.wait_writable(&mut stop).await {
                return;
            }
        }
        tokio::task::consume_budget().await;
    }
    if !*stop.borrow() {
        for target in targets {
            target.finish_route();
        }
    }
}

pub(crate) async fn run<'a>(
    source: &ChannelHandle,
    targets: impl Iterator<Item = &'a ChannelHandle>,
    stop: watch::Receiver<bool>,
) {
    macro_rules! route {
        ($($variant:ident),*) => {
            match source {
                $(ChannelHandle::$variant(channel) => {
                    let targets = targets.map(|target| match target {
                        ChannelHandle::$variant(t) => t,
                        _ => unreachable!("validated pipe types"),
                    }).collect();
                    forward(channel, targets, stop).await
                })*
            }
        };
    }
    route!(Message, Image, Tensor, Bytes)
}
