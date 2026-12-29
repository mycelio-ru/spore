//! One-in, one-out PCM gain filter using only the safe SDK.
use signal_processor_sdk::Error;
use signal_processor_sdk::{Plugin, PortResult, Ports, Property, SamplePort, Value, sys::*};
use std::{ffi::CStr, sync::Mutex};

const PCM: &[SporeMode] = &[SporeMode {
    format: SPORE_FMT_F32,
    channels: 1,
    sample_rate_hz: 48_000.,
    layout: SPORE_LAYOUT_INTERLEAVED,
    scale: SPORE_SCALE_ANY,
    zero_code: 0.,
    full_scale: 0.,
}];

struct Gain(Mutex<f32>);

impl Plugin for Gain {
    const INPUTS: &'static [SamplePort] = &[SamplePort::new(c"in", SPORE_PCM, true, PCM)];
    const OUTPUTS: &'static [SamplePort] = &[SamplePort::new(c"out", SPORE_PCM, true, PCM)];
    const VARIABLES: &'static [Property] = &[Property::new(c"gain", SPORE_F64, SPORE_READ_WRITE)];

    fn create(_: &[(&CStr, Value)]) -> Result<Self, Error> {
        Ok(Self(Mutex::new(1.0)))
    }

    fn set(&self, name: &CStr, v: Value) -> Result<(), Error> {
        if let Value::Real(gain) = v
            && name == c"gain"
            && (gain as f32).is_finite()
        {
            *self.0.lock().unwrap() = gain as f32;
            return Ok(());
        }
        Err(Error::Invalid("expected a finite F32 gain".into()))
    }

    fn get(&self, name: &CStr) -> Result<Value, Error> {
        if name != c"gain" {
            return Err(Error::UnknownVariable);
        }
        Ok(Value::Real((*self.0.lock().unwrap()).into()))
    }

    fn run(&self, ports: Ports<'_>) -> PortResult<()> {
        ports.process(c"in", c"out", |input, output| {
            let gain = *self.0.lock().unwrap();
            let (samples, _) = input.bytes().as_chunks::<4>();
            let (destinations, _) = output.bytes_mut().as_chunks_mut::<4>();
            for (&sample, dest) in samples.iter().zip(destinations) {
                *dest = (f32::from_ne_bytes(sample) * gain).to_ne_bytes();
            }
            Ok(())
        })
    }
}

signal_processor_sdk::export!(Gain);
