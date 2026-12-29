use crate::Result;
use crate::processor::Stream;
use signal_processor_abi::*;
use std::sync::Arc;
use tokio::{
    sync::{oneshot, watch},
    task::JoinHandle,
};

mod alsa;
pub(super) mod sigmf;
pub(super) mod soapy;

#[derive(Clone)]
pub(super) enum Backend {
    Sigmf(sigmf::Settings),
    AudioInput(audio::Device),
    AudioOutput(audio::Device),
    Radio(soapy::Settings),
}

pub(super) enum Capture {
    Sigmf(sigmf::Reader),
    Radio(soapy::RadioStream),
    Audio(alsa::Input),
}

impl Backend {
    pub fn open(self, modes: &[SporeMode]) -> Result<Capture> {
        match self {
            Self::Sigmf(settings) => settings.open(modes).map(Capture::Sigmf),
            Self::Radio(settings) => settings.open(modes).map(Capture::Radio),
            Self::AudioInput(device) => alsa::Input::open(device, modes).map(Capture::Audio),
            Self::AudioOutput(_) => Err(crate::Error::OutputCapture),
        }
    }
}

impl Capture {
    pub fn settings(&self) -> (SporeMode, Option<f64>, usize) {
        match self {
            Self::Sigmf(rx) => (
                rx.settings.mode,
                rx.settings.center_hz,
                rx.settings.block_frames,
            ),
            Self::Radio(rx) => (rx.mode, Some(rx.center), rx.frames),
            Self::Audio(input) => (input.mode, None, input.frames),
        }
    }
}

pub(super) struct Transmit {
    pub hz: f64,
    pub owner: watch::Receiver<()>,
    pub permit: oneshot::Receiver<()>,
}

pub(super) struct Device {
    pub backend: Backend,
    worker: Option<Worker>,
}
type Completion = watch::Receiver<Option<Result<(), std::sync::Arc<crate::Error>>>>;

struct Worker {
    stop: watch::Sender<bool>,
    done: Completion,
    task: JoinHandle<()>,
}

impl Device {
    pub fn new(backend: Backend) -> Self {
        Self {
            backend,
            worker: None,
        }
    }

    pub async fn start(
        &mut self,
        stream: Arc<Stream>,
        capture: Option<Capture>,
        tx: Option<Transmit>,
    ) -> Result<()> {
        let (ready, opened) = oneshot::channel();
        let (stop, signal) = watch::channel(false);
        let (done, completion) = watch::channel(None);
        let backend = self.backend.clone();
        let task = tokio::task::spawn_blocking(move || {
            let result = match (capture, backend, tx) {
                (Some(Capture::Sigmf(rx)), _, None) => rx.run(&stream, signal, ready),
                (Some(Capture::Radio(rx)), _, None) => rx.run(&stream, signal, ready),
                (Some(Capture::Audio(input)), _, None) => input.run(&stream, signal, ready),
                (None, Backend::AudioOutput(device), None) => {
                    alsa::play(&device, &stream, signal, ready)
                }
                (None, Backend::Radio(settings), Some(tx)) => settings
                    .open_tx(tx.hz, stream.pool.mode())
                    .and_then(|radio| radio.transmit(&stream, signal, ready, tx.permit, tx.owner)),
                _ => Err(crate::Error::DeviceBinding),
            };
            done.send_replace(Some(result.map_err(Arc::new)));
        });
        if opened.await.is_err() {
            task.await?;
            return Err(completion
                .borrow()
                .as_ref()
                .and_then(|r| r.as_ref().err())
                .cloned()
                .map_or(crate::Error::DeviceStopped, crate::Error::Worker));
        }
        self.worker = Some(Worker {
            stop,
            done: completion,
            task,
        });
        Ok(())
    }

    pub fn completion(&self) -> Completion {
        self.worker.as_ref().expect("started device").done.clone()
    }
    pub fn interrupt(&self) {
        if let Some(worker) = &self.worker {
            worker.stop.send_replace(true);
        }
    }
    pub async fn stop(&mut self) -> Result<()> {
        if let Some(worker) = self.worker.take() {
            worker.stop.send_replace(true);
            worker.task.await?;
            if let Some(Err(error)) = &*worker.done.borrow() {
                return Err(crate::Error::Worker(error.clone()));
            }
        }
        Ok(())
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        self.interrupt();
    }
}

// Sources write directly into the unpublished block. A zero-frame read retries.
fn capture(
    stream: &Stream,
    mut stop: watch::Receiver<bool>,
    length: Option<u64>,
    mut read: impl FnMut(&mut [u8], &mut SporeBlockInfo) -> Result<()>,
) -> Result<u64> {
    let mut position = 0;
    'capture: while !*stop.borrow() && length != Some(position) {
        let Some(mut write) = stream.pool.acquire() else {
            futures_lite::future::block_on(async {
                tokio::select! {
                    _ = stop.wait_for(|s| *s) => (),
                    _ = stream.pool.wait_available() => (),
                }
            });
            continue;
        };
        let mut info = SporeBlockInfo {
            mode: stream.pool.mode(),
            generation: stream.generation,
            position,
            frames: 0,
            flags: 0,
            lost_frames: 0,
            center_hz: 0.,
            time_ns: 0,
        };
        let result = read(write.bytes_mut(), &mut info);
        if *stop.borrow() {
            break;
        }
        result?;
        if info.frames == 0 {
            continue;
        }
        let block =
            Arc::new(stream.finish(write, info).map_err(|(_, s)| {
                crate::Error::CaptureBlock(format!("invalid capture block: {s}"))
            })?);
        loop {
            match stream.try_publish(&block) {
                SPORE_OK => break,
                SPORE_WOULD_BLOCK => {
                    if !futures_lite::future::block_on(stream.channel.wait_writable(&mut stop)) {
                        break 'capture;
                    }
                }
                SPORE_CANCELLED => break 'capture,
                status => {
                    return Err(crate::Error::Publish(format!(
                        "capture publish failed: {status}"
                    )));
                }
            }
        }
        position += info.frames;
    }
    Ok(position)
}
