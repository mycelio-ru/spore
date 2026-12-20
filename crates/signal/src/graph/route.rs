use crate::processor::{ReadId, Stream};
use crate::stream::StreamBlock;
use channel::Fanout;
use std::sync::{Arc, Mutex};
use tokio::{sync::watch, task::JoinHandle};

struct Targets {
    streams: Vec<Arc<Stream>>,
    fanout: Fanout<ReadId, Arc<StreamBlock>>,
}
impl Targets {
    fn new(streams: Vec<Arc<Stream>>) -> Arc<Self> {
        let fanout = Fanout::new(streams.iter().map(|s| s.channel.clone()).collect())
            .expect("validated pipe destinations");
        Arc::new(Self { streams, fanout })
    }
}
pub(super) struct Route {
    end: Arc<Mutex<Option<u32>>>,
    targets: watch::Sender<Arc<Targets>>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}
impl Route {
    pub fn start(source: Arc<Stream>, dst: Vec<Arc<Stream>>) -> Self {
        let (targets, rx) = watch::channel(Targets::new(dst));
        let (stop, signal) = watch::channel(false);
        let end = Arc::default();
        let task = tokio::spawn(run(source, rx, signal, Arc::clone(&end)));
        Self {
            targets,
            stop,
            task,
            end,
        }
    }
    pub fn update(&self, dst: Vec<Arc<Stream>>) {
        if self
            .targets
            .borrow()
            .streams
            .iter()
            .map(Arc::as_ptr)
            .eq(dst.iter().map(Arc::as_ptr))
        {
            return;
        }
        let end = self.end.lock().unwrap();
        if let Some(code) = *end {
            for target in &dst {
                target.end(code);
            }
        }
        self.targets.send_replace(Targets::new(dst));
    }
    pub async fn stop(self) {
        self.stop.send_replace(true);
        let _ = self.task.await;
    }
}
async fn run(
    source: Arc<Stream>,
    mut targets: watch::Receiver<Arc<Targets>>,
    mut stop: watch::Receiver<bool>,
    end: Arc<Mutex<Option<u32>>>,
) {
    loop {
        let msg = tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => return,
            msg = source.recv() => match msg {
                Ok(m) => m,
                Err(code) => {
                    let mut end = end.lock().unwrap();
                    *end = Some(code);
                    for dst in &targets.borrow().streams {
                        dst.end(code);
                    }
                    return;
                }
            }
        };
        loop {
            let routing = targets.borrow_and_update().clone();
            // The read lock orders a whole atomic fanout with branch attachment/removal.
            let blocked = {
                let current = targets.borrow();
                if !Arc::ptr_eq(&current, &routing) {
                    continue;
                }
                match routing.fanout.try_send(&msg) {
                    Ok(()) => break,
                    Err(channel::TrySendError::Full(ch)) => ch,
                    Err(channel::TrySendError::Closed(_)) => return,
                }
            };
            tokio::select! {
                changed = targets.changed() => if changed.is_err() { return; },
                ready = blocked.wait_writable(&mut stop) => {
                    // A detached queue can close in the same turn as the target update.
                    if !ready && !targets.has_changed().unwrap_or(false) {
                        return;
                    }
                },
            }
        }
        tokio::task::consume_budget().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{processor::StreamQueue, stream::BlockPool};
    use channel::Buffer;
    use signal_processor_abi::*;
    use std::time::Duration;

    #[tokio::test]
    async fn detaching_and_closing_a_blocked_branch_keeps_the_pending_block() {
        let mode = SporeMode {
            format: SPORE_FMT_F32,
            channels: 1,
            sample_rate_hz: 48_000.,
            layout: SPORE_LAYOUT_INTERLEAVED,
            scale: SPORE_SCALE_ANY,
            zero_code: 0.,
            full_scale: 0.,
        };
        let pool = BlockPool::new(mode, 1, 1).unwrap();
        let stream = |capacity| {
            Stream::new(
                Arc::new(StreamQueue::new(Buffer::Block(capacity))),
                pool.clone(),
                1,
                None,
            )
            .unwrap()
        };
        let source = stream(1);
        let healthy = stream(1);
        let blocked = stream(0);
        let block = Arc::new(
            source
                .finish(
                    pool.acquire().unwrap(),
                    SporeBlockInfo {
                        mode,
                        frames: 1,
                        generation: 1,
                        position: 0,
                        flags: 0,
                        lost_frames: 0,
                        center_hz: 0.,
                        time_ns: 0,
                    },
                )
                .map_err(|(_, s)| s)
                .unwrap(),
        );
        assert_eq!(source.try_publish(&block), SPORE_OK);
        let route = Route::start(source.clone(), vec![blocked.clone(), healthy.clone()]);
        let (_tx, mut stop) = watch::channel(false);
        tokio::time::timeout(Duration::from_secs(2), async {
            assert!(source.channel.wait_writable(&mut stop).await);
            source.close();
            route.update(vec![healthy.clone()]);
            blocked.end(SPORE_CANCELLED);
            assert!(Arc::ptr_eq(&block, &healthy.recv().await.unwrap()));
            assert_eq!(healthy.recv().await.unwrap_err(), SPORE_EOF);
        })
        .await
        .unwrap();
        route.stop().await;
    }
}
