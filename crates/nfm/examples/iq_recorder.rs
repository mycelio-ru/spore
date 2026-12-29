//! Record a contiguous CS8 stream without overwriting an existing file.
#[path = "../src/modes.rs"]
mod modes;

use signal_processor_sdk::Error;
use signal_processor_sdk::{Plugin, PortResult, Ports, Property, SamplePort, Value, sys::*};
use std::{
    ffi::CStr,
    fs::File,
    io::{BufWriter, Write},
};

struct Recorder(String);

impl Plugin for Recorder {
    const INPUTS: &'static [SamplePort] = &[SamplePort::new(
        c"iq_in",
        SPORE_IQ,
        true,
        &[modes::iq(12_000_000)],
    )];
    const PARAMS: &'static [Property] = &[Property::new(c"path", SPORE_STRING, SPORE_REQUIRED)];

    fn create(params: &[(&CStr, Value)]) -> Result<Self, Error> {
        let [(_, Value::String(path))] = params else {
            return Err(Error::Invalid("expected I/Q path".into()));
        };
        Ok(Self(path.to_str()?.to_owned()))
    }

    fn run(&self, ports: Ports<'_>) -> PortResult<()> {
        let input = ports.input(c"iq_in")?;
        let file = File::create_new(&self.0).map_err(|_| SPORE_INVALID_CONFIG)?;
        let mut writer = BufWriter::new(file);
        let mut position = 0;
        while let Some(block) = input.read_wait()? {
            let info = block.info();
            if info.position != position || info.flags & SPORE_DISCONTINUITY != 0 {
                return Err(SPORE_INVALID_CONFIG);
            }
            writer
                .write_all(block.bytes())
                .map_err(|_| SPORE_INTERNAL_ERROR)?;
            position += info.frames;
        }
        writer.flush().map_err(|_| SPORE_INTERNAL_ERROR)
    }
}

signal_processor_sdk::export!(Recorder);
