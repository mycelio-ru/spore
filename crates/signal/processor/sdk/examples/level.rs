//! Publish one RMS value per complete 100 ms of mono PCM.
use signal_processor_sdk::Error;
use signal_processor_sdk::{Plugin, PortResult, Ports, SamplePort, Value, sys::*};
use std::ffi::CStr;

const WINDOW: usize = 4800;
const PCM: SporeMode = SporeMode {
    format: SPORE_FMT_F32,
    channels: 1,
    sample_rate_hz: 48_000.,
    layout: SPORE_LAYOUT_INTERLEAVED,
    scale: SPORE_SCALE_ANY,
    zero_code: 0.,
    full_scale: 0.,
};

struct Level;

impl Plugin for Level {
    const INPUTS: &'static [SamplePort] = &[SamplePort::new(c"pcm_in", SPORE_PCM, true, &[PCM])];
    const OUTPUTS: &'static [SamplePort] = &[SamplePort::new(
        c"rms_out",
        SPORE_PCM,
        true,
        &[SporeMode {
            sample_rate_hz: PCM.sample_rate_hz / WINDOW as f64,
            ..PCM
        }],
    )];

    fn create(_: &[(&CStr, Value)]) -> Result<Self, Error> {
        Ok(Self)
    }

    fn run(&self, ports: Ports<'_>) -> PortResult<()> {
        let input = ports.input(c"pcm_in")?;
        let output = ports.output(c"rms_out")?;
        let mut count = 0;
        let mut power = 0.;
        let mut gap = false;
        let mut position = 0;
        while let Some(block) = input.read_wait()? {
            let info = block.info();
            if info.flags & SPORE_DISCONTINUITY != 0 {
                count = 0;
                power = 0.;
                gap = true;
            }
            for &sample in block.bytes().as_chunks::<4>().0 {
                let x = f64::from(f32::from_ne_bytes(sample));
                power += x * x;
                count += 1;
                if count == WINDOW {
                    let rms = (power / WINDOW as f64).sqrt() as f32;
                    let mut write = output.acquire_wait(1)?;
                    write.bytes_mut()[..4].copy_from_slice(&rms.to_ne_bytes());
                    write.publish_wait(SporeBlockInfo {
                        mode: output.mode(),
                        generation: info.generation,
                        position,
                        frames: 1,
                        flags: if gap { SPORE_DISCONTINUITY } else { 0 },
                        time_ns: 0,
                        center_hz: 0.,
                        lost_frames: 0,
                    })?;
                    position += 1;
                    gap = false;
                    power = 0.;
                    count = 0;
                }
            }
        }
        output.close()
    }
}

signal_processor_sdk::export!(Level);
