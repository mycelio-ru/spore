//! Mono F32 speech at 48 kHz to baseband CS8 at 12 MS/s. No device or PTT control.
#[path = "../src/modes.rs"]
mod modes;
#[path = "../src/modulator.rs"]
mod modulator;

use modulator::{FACTOR, FADE, HALF, IQ_HZ, Modulator, TAPS};
use signal_processor_sdk::Error;
use signal_processor_sdk::{Output, Plugin, PortResult, Ports, SamplePort, Value, sys::*};
use std::ffi::CStr;

struct Transmitter;

struct Segment {
    tx: Modulator,
    pcm: Vec<f64>,
    next: SporeBlockInfo,
}

fn iq_frames(pcm: u64) -> PortResult<u64> {
    pcm.checked_mul(FACTOR as u64).ok_or(SPORE_INVALID_CONFIG)
}

impl Segment {
    fn new(info: SporeBlockInfo, mode: SporeMode, gap: bool) -> PortResult<Self> {
        let known = info.flags & SPORE_HAS_LOST_FRAMES != 0;
        Ok(Self {
            tx: Modulator::new(),
            pcm: vec![0.; HALF],
            next: SporeBlockInfo {
                mode,
                generation: info.generation,
                position: iq_frames(info.position)?,
                frames: 0,
                flags: if gap { SPORE_DISCONTINUITY } else { 0 }
                    | (info.flags & SPORE_HAS_LOST_FRAMES),
                lost_frames: if known {
                    iq_frames(info.lost_frames)?
                } else {
                    0
                },
                center_hz: 0.,
                time_ns: 0,
            },
        })
    }

    fn emit(&mut self, output: Output<'_>, end: bool) -> PortResult<()> {
        // Look ahead through the entire fade so EOF never requires editing published samples.
        let pending = self.pcm.len() - HALF;
        let ready = if end {
            self.pcm.resize(self.pcm.len() + HALF, 0.);
            pending
        } else {
            pending.saturating_sub(FADE)
        };
        let mut sent = 0;
        while sent < ready {
            let mut write = output.acquire_wait(FACTOR as u64)?;
            let (groups, _) = write.bytes_mut().as_chunks_mut::<{ 2 * FACTOR }>();
            let count = groups.len().min(ready - sent);
            for group in &mut groups[..count] {
                self.tx
                    .encode(&self.pcm[sent..sent + TAPS], pending - sent, group);
                sent += 1;
            }
            self.next.frames = iq_frames(count as u64)?;
            write.publish_wait(self.next)?;
            self.next.position += self.next.frames;
            self.next.flags = 0;
            self.next.lost_frames = 0;
        }
        self.pcm.drain(..ready);
        Ok(())
    }
}

impl Plugin for Transmitter {
    const INPUTS: &'static [SamplePort] =
        &[SamplePort::new(c"pcm_in", SPORE_PCM, true, &[modes::PCM])];
    const OUTPUTS: &'static [SamplePort] = &[SamplePort::new(
        c"iq_out",
        SPORE_IQ,
        true,
        &[modes::iq(IQ_HZ as u32)],
    )];

    fn create(_: &[(&CStr, Value)]) -> Result<Self, Error> {
        Ok(Self)
    }

    fn run(&self, ports: Ports<'_>) -> PortResult<()> {
        let input = ports.input(c"pcm_in")?;
        let output = ports.output(c"iq_out")?;
        let mut segment: Option<Segment> = None;
        let mut expected = None;
        while let Some(block) = input.read_wait()? {
            let info = block.info();
            let gap = info.flags & (SPORE_DISCONTINUITY | SPORE_HAS_LOST_FRAMES) != 0
                || expected.is_some_and(|next| next != (info.generation, info.position));
            let end = info
                .position
                .checked_add(info.frames)
                .ok_or(SPORE_INVALID_CONFIG)?;
            iq_frames(end)?;
            expected = Some((info.generation, end));
            if gap && let Some(mut old) = segment.take() {
                old.emit(output, true)?;
            }
            if segment.is_none() {
                segment = Some(Segment::new(info, output.mode(), gap)?);
            }
            let current = segment.as_mut().unwrap();
            for &sample in block.bytes().as_chunks::<4>().0 {
                let x = f32::from_ne_bytes(sample);
                if !x.is_finite() {
                    return Err(SPORE_INVALID_CONFIG);
                }
                current.pcm.push(f64::from(x));
            }
            drop(block);
            current.emit(output, false)?;
        }
        if let Some(mut last) = segment {
            last.emit(output, true)?;
        }
        output.close()
    }
}

signal_processor_sdk::export!(Transmitter);
