use crate::processor::Stream;
use anyhow::{Context, Result, bail, ensure};
use audio::{AudioInput, AudioOutput, PcmFormat, PcmMode};
use signal_processor_abi::*;
use tokio::sync::{oneshot, watch};

fn pcm_mode(mode: SporeMode) -> Result<PcmMode> {
    ensure!(
        mode.layout == SPORE_LAYOUT_INTERLEAVED,
        "unsupported PCM layout"
    );
    let format = match mode.format {
        SPORE_FMT_F32 => PcmFormat::F32,
        SPORE_FMT_S16 => PcmFormat::S16,
        _ => bail!("unsupported PCM format"),
    };
    let sample_rate_hz = mode.sample_rate_hz as u32;
    ensure!(
        mode.sample_rate_hz == f64::from(sample_rate_hz),
        "invalid PCM sample rate"
    );
    Ok(PcmMode {
        format,
        channels: mode.channels,
        sample_rate_hz,
    })
}

pub(super) fn play(
    device: &audio::Device,
    stream: &Stream,
    mut stop: watch::Receiver<bool>,
    ready: oneshot::Sender<()>,
) -> Result<()> {
    let mode = stream.pool.mode();
    let mut pcm = AudioOutput::open(device, pcm_mode(mode)?).with_context(|| {
        format!(
            "open ALSA device '{device}' for {}",
            super::super::plan::describe(&mode)
        )
    })?;
    if ready.send(()).is_err() {
        return Ok(());
    }
    let width = mode.frame_bytes().context("missing PCM frame size")?;
    loop {
        let msg = futures_lite::future::block_on(async {
            tokio::select! {
                biased;
                _ = stop.wait_for(|s| *s) => Err(SPORE_CANCELLED),
                msg = stream.recv() => msg,
            }
        });
        match msg {
            Ok(block) => {
                let mut bytes = block.bytes();
                while !bytes.is_empty() && !*stop.borrow() {
                    let written = pcm
                        .write(bytes)
                        .with_context(|| format!("play ALSA output '{device}'"))?;
                    bytes = &bytes[written * width..];
                }
            }
            Err(SPORE_EOF) => break,
            Err(SPORE_CANCELLED) => return Ok(()),
            Err(status) => bail!("PCM stream failed with status {status}"),
        }
    }
    while !*stop.borrow() && !pcm.drain()? {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    Ok(())
}

pub(crate) struct Input {
    pcm: AudioInput,
    device: audio::Device,
    pub mode: SporeMode,
    pub frames: usize,
}

impl Input {
    pub fn open(device: audio::Device, modes: &[SporeMode]) -> Result<Self> {
        let mut last_error = None;
        for &candidate in modes {
            let rates = if candidate.sample_rate_hz == 0. {
                &[48_000., 44_100.][..]
            } else {
                std::slice::from_ref(&candidate.sample_rate_hz)
            };
            for &sample_rate_hz in rates {
                let mode = SporeMode {
                    sample_rate_hz,
                    scale: SPORE_SCALE_EXACT,
                    zero_code: 0.,
                    full_scale: if candidate.format == SPORE_FMT_F32 {
                        1.
                    } else {
                        32768.
                    },
                    ..candidate
                };
                if !candidate.accepts(&mode) {
                    continue;
                }
                match pcm_mode(mode).and_then(|mode| AudioInput::open(&device, mode)) {
                    Ok(pcm) => {
                        let frames = pcm.period_frames().min(super::super::BLOCK_FRAMES);
                        return Ok(Self {
                            pcm,
                            device,
                            mode,
                            frames,
                        });
                    }
                    Err(e) => last_error = Some(e),
                }
            }
        }
        Err(last_error.unwrap_or_else(|| anyhow::anyhow!("incompatible PCM scale")))
            .with_context(|| format!("open ALSA input '{device}'"))
    }

    pub fn run(
        mut self,
        stream: &Stream,
        stop: watch::Receiver<bool>,
        ready: oneshot::Sender<()>,
    ) -> Result<()> {
        self.pcm
            .start()
            .with_context(|| format!("start ALSA input '{}'", self.device))?;
        if ready.send(()).is_err() {
            return Ok(());
        }
        super::capture(stream, stop, None, |bytes, info| {
            if let Some(read) = self.pcm.read(bytes)? {
                info.frames = read.frames as u64;
                if read.discontinuity {
                    info.flags |= SPORE_DISCONTINUITY;
                }
            }
            Ok(())
        })
        .with_context(|| format!("capture ALSA input '{}'", self.device))?;
        Ok(())
    }
}
