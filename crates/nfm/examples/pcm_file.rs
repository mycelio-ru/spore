//! Finite mono 48 kHz F32 source for the offline NFM test.
#[expect(dead_code, reason = "this source uses only the PCM mode")]
#[path = "../src/modes.rs"]
mod modes;

use signal_processor_sdk::Error;
use signal_processor_sdk::{Plugin, PortResult, Ports, Property, SamplePort, Value, sys::*};
use std::{ffi::CStr, fs::File, io::Read};

struct Source(String);

impl Plugin for Source {
    const OUTPUTS: &'static [SamplePort] =
        &[SamplePort::new(c"pcm_out", SPORE_PCM, true, &[modes::PCM])];
    const PARAMS: &'static [Property] = &[Property::new(c"path", SPORE_STRING, SPORE_REQUIRED)];

    fn create(params: &[(&CStr, Value)]) -> Result<Self, Error> {
        let [(_, Value::String(path))] = params else {
            return Err(Error::Invalid("expected PCM path".into()));
        };
        Ok(Self(path.to_str()?.to_owned()))
    }

    fn run(&self, ports: Ports<'_>) -> PortResult<()> {
        let out = ports.output(c"pcm_out")?;
        let mut file = File::open(&self.0).map_err(|_| SPORE_INVALID_CONFIG)?;
        let meta = file.metadata().map_err(|_| SPORE_INTERNAL_ERROR)?;
        if !meta.is_file() || meta.len() % 4 != 0 {
            return Err(SPORE_INVALID_CONFIG);
        }
        let length = meta.len() / 4;
        let mut position = 0;
        while position < length {
            let mut write = out.acquire_wait(1)?;
            let bytes = write.bytes_mut();
            let frames = (length - position).min(bytes.len() as u64 / 4);
            file.read_exact(&mut bytes[..frames as usize * 4])
                .map_err(|_| SPORE_INTERNAL_ERROR)?;
            write.publish_wait(SporeBlockInfo {
                mode: out.mode(),
                position,
                frames,
                generation: 0,
                flags: 0,
                lost_frames: 0,
                time_ns: 0,
                center_hz: 0.,
            })?;
            position += frames;
        }
        out.close()
    }
}

signal_processor_sdk::export!(Source);
