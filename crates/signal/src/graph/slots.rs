use crate::processor::Stream;
use crate::stream::StreamBlock;
use channel::{Buffer, metrics::Metrics};
use signal_processor_abi::*;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

/// One receiver pins the generation visible when opened, including the first future generation.
#[derive(Clone)]
pub struct StreamReader(watch::Receiver<Option<Arc<Stream>>>);
impl StreamReader {
    pub fn generation(&self) -> Option<u64> {
        self.0.borrow().as_ref().map(|stream| stream.generation)
    }

    pub fn try_recv(&self) -> Result<Option<Arc<StreamBlock>>, SporeStatus> {
        self.0.borrow().as_ref().map_or(Ok(None), |s| s.try_recv())
    }
    async fn stream(&self) -> Result<Arc<Stream>, SporeStatus> {
        let mut rx = self.0.clone();
        let stream = rx
            .wait_for(Option::is_some)
            .await
            .map_err(|_| SPORE_CANCELLED)?
            .as_ref()
            .unwrap()
            .clone();
        Ok(stream)
    }
    pub async fn recv(&self) -> Result<Arc<StreamBlock>, SporeStatus> {
        self.stream().await?.recv().await
    }
    pub async fn send(&self, msg: Arc<StreamBlock>) -> Result<(), SporeStatus> {
        let stream = self.stream().await?;
        let (_tx, mut stop) = watch::channel(false);
        loop {
            match stream.try_publish(&msg) {
                SPORE_OK => return Ok(()),
                SPORE_WOULD_BLOCK => tokio::select! {
                    status=stream.wait_closed()=>return Err(status),
                    _=stream.channel.wait_writable(&mut stop)=>{},
                },
                status => return Err(status),
            }
        }
    }
}
pub struct Slot {
    current: Mutex<watch::Sender<Option<Arc<Stream>>>>,
    pub(super) buffer: Buffer,
    pub(super) metrics: Metrics,
    pub published: bool,
    pub pipe_source: bool,
}
impl Slot {
    pub fn new(buffer: Buffer, metrics: Metrics, published: bool, pipe_source: bool) -> Self {
        Self {
            current: Mutex::new(watch::Sender::new(None)),
            buffer,
            metrics,
            published,
            pipe_source,
        }
    }

    pub fn open(&self) -> StreamReader {
        StreamReader(self.current.lock().unwrap().subscribe())
    }
    pub(super) fn bind(&self, stream: Arc<Stream>) {
        let mut current = self.current.lock().unwrap();
        if current.borrow().is_some() {
            *current = watch::Sender::new(Some(stream));
        } else {
            current.send_replace(Some(stream));
        }
    }
}
pub type Slots = Arc<BTreeMap<String, Slot>>;

#[tokio::test]
async fn last_graph_releases_spare_buffers_but_preserves_unread_data() -> anyhow::Result<()> {
    use super::{Action, Config, Endpoint, GraphConfig, Signals};
    use std::{path::Path, time::Duration};

    let graph = || GraphConfig {
        ports: vec![Endpoint {
            kind: "signal-device".into(),
            id: "file".into(),
            port: "iq_out".into(),
            channel: "iq".into(),
        }],
        channels: ["iq".into()].into(),
    };
    let file = toml::from_str(
        "id='file'\nbackend='sigmf'\n[options]\npath='../nfm/fixtures/tone.sigmf-meta'",
    )?;
    let slot = Slot::new(Buffer::Block(1), Metrics::default(), true, false);
    let signals = Signals::new(
        Config {
            config_dir: Path::new(env!("CARGO_MANIFEST_DIR")),
            signal_devices: &BTreeMap::from([("file".into(), file)]),
            audio_inputs: &BTreeMap::new(),
            audio_outputs: &BTreeMap::new(),
            signal_graphs: &BTreeMap::from([("a".into(), graph()), ("b".into(), graph())]),
            pipes: &BTreeMap::new(),
        },
        BTreeMap::new(),
        Arc::new(BTreeMap::from([("iq".into(), slot)])),
        tokio::sync::watch::channel(false).1,
    )?;
    let slot = signals.published_slot("iq").unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let reader = slot.open();
        signals.command("a", Action::Start).await?;
        signals.command("b", Action::Start).await?;
        let pool = reader.stream().await.unwrap().pool.clone();
        let held = reader.recv().await.unwrap();
        let bytes = held.bytes().to_vec();
        signals.command("a", Action::Stop).await?;
        assert!(pool.acquire().is_some());
        assert_eq!(
            reader.recv().await.unwrap().info().position,
            held.info().frames
        );
        signals.command("b", Action::Stop).await?;
        assert_eq!(reader.recv().await.unwrap_err(), SPORE_CANCELLED);
        assert!(
            pool.acquire().is_none(),
            "retired pool still has free buffers"
        );
        assert_eq!(held.bytes(), bytes);
        drop(held);
        assert!(
            pool.acquire().is_none(),
            "late release repopulated retired pool"
        );

        signals.command("a", Action::Start).await?;
        let next = slot.open();
        assert_ne!(next.generation(), reader.generation());
        let next_pool = next.stream().await.unwrap().pool.clone();
        // Leave the short tail in the queue until after the graph has completed.
        let mut frames = 0;
        while frames + next_pool.capacity_frames() < 28_800 {
            frames += next.recv().await.unwrap().info().frames as usize;
        }
        assert_eq!(signals.command("a", Action::Wait).await?, Some("eof"));
        assert!(next_pool.acquire().is_none());
        let tail = next.recv().await.unwrap();
        assert_eq!(tail.info().position, frames as u64);
        assert_eq!(tail.info().position + tail.info().frames, 28_800);
        assert_eq!(next.recv().await.unwrap_err(), SPORE_EOF);
        Ok::<_, anyhow::Error>(())
    })
    .await?
}
