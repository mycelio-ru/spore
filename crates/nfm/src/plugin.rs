use crate::{engine, receiver::Receiver};
use signal_processor_sdk::Error;
use signal_processor_sdk::{Plugin, PortResult, Ports, Property, SamplePort, Value, sys::*};
use std::{ffi::CStr, sync::Mutex};

#[path = "modes.rs"]
mod modes;
pub(crate) use modes::{PCM, PCM_HZ, iq};
pub(crate) const CHANNEL_HZ: f32 = 6_250.;

struct Settings {
    freq_hz: i64,
    squelch_db: f64,
    min_power: f32,
    capture: Option<(Option<f64>, f64)>,
}

fn in_band(station: i64, center: Option<f64>, rate: f64) -> bool {
    // Without an RF reference only explicit demodulation at baseband is meaningful.
    let Some(center) = center else {
        return station == 0;
    };
    (station as f64 - center).abs() + f64::from(CHANNEL_HZ) < rate * 0.5
}

struct Nfm(Mutex<Settings>);

impl Plugin for Nfm {
    const INPUTS: &'static [SamplePort] =
        &[SamplePort::new(c"iq_in", SPORE_IQ, true, engine::MODES)];
    const OUTPUTS: &'static [SamplePort] = &[
        SamplePort::new(c"audio_out", SPORE_PCM, true, &[PCM]),
        SamplePort::new(c"carrier_out", SPORE_PCM, false, &[PCM]),
    ];
    const PARAMS: &'static [Property] =
        &[Property::new(c"freq_hz", SPORE_I64, SPORE_REQUIRED).with_unit(c"Hz")];
    const VARIABLES: &'static [Property] = &[
        Property::new(c"freq_hz", SPORE_I64, SPORE_READ_WRITE).with_unit(c"Hz"),
        Property::new(c"squelch_db", SPORE_F64, SPORE_READ_WRITE).with_unit(c"dBFS"),
    ];

    fn create(params: &[(&CStr, Value)]) -> Result<Self, Error> {
        let freq = params
            .iter()
            .find(|(k, _)| *k == c"freq_hz")
            .map(|(_, v)| v);
        let Some(Value::Integer(freq_hz @ 0..)) = freq else {
            return Err(Error::Invalid(
                "expected nonnegative integer freq_hz".into(),
            ));
        };
        let squelch_db = -18.0_f64;
        Ok(Self(Mutex::new(Settings {
            freq_hz: *freq_hz,
            squelch_db,
            min_power: 10f64.powf(squelch_db / 10.) as f32,
            capture: None,
        })))
    }

    fn set(&self, name: &CStr, value: Value) -> Result<(), Error> {
        let mut settings = self.0.lock().unwrap();
        match (name.to_bytes(), value) {
            (b"freq_hz", Value::Integer(f @ 0..)) => {
                if settings
                    .capture
                    .is_some_and(|(center, rate)| !in_band(f, center, rate))
                {
                    return Err(Error::Invalid(
                        "station is outside the captured band".into(),
                    ));
                }
                settings.freq_hz = f;
            }
            (b"squelch_db", Value::Real(db)) if (-120. ..=0.).contains(&db) => {
                settings.squelch_db = db;
                settings.min_power = 10f64.powf(db / 10.) as f32;
            }
            _ => {
                return Err(Error::Invalid(
                    "expected a nonnegative freq_hz or squelch_db in [-120, 0] dBFS".into(),
                ));
            }
        }
        Ok(())
    }

    fn get(&self, name: &CStr) -> Result<Value, Error> {
        let settings = self.0.lock().unwrap();
        match name.to_bytes() {
            b"freq_hz" => Ok(Value::Integer(settings.freq_hz)),
            b"squelch_db" => Ok(Value::Real(settings.squelch_db)),
            _ => Err(Error::UnknownVariable),
        }
    }

    fn run(&self, ports: Ports<'_>) -> PortResult<()> {
        let input = ports.input(c"iq_in")?;
        let output = ports.output(c"audio_out")?;
        let carrier = ports.output(c"carrier_out").ok();
        let rate = input.mode().sample_rate_hz;
        let mut rx = Receiver::new(rate as u32)?;
        while let Some(block) = input.read_wait()? {
            let mut info = block.info();
            let center = (info.flags & SPORE_HAS_CENTER_HZ != 0).then_some(info.center_hz);
            let (station, min_power) = {
                let mut settings = self.0.lock().unwrap();
                if !in_band(settings.freq_hz, center, rate) {
                    return Err(SPORE_INCOMPATIBLE_FORMAT);
                }
                settings.capture = Some((center, rate));
                (settings.freq_hz, settings.min_power)
            };
            info.center_hz = center.unwrap_or(0.);
            rx.begin(&info, station)?;
            let (samples, _) = block.bytes().as_chunks::<2>();
            let mut samples = rx.align(samples);
            while !samples.is_empty() {
                if samples.len() < rx.input_capacity(1) {
                    rx.decode(samples, min_power, &mut [], None)?;
                    break;
                }
                let mut write = output.acquire_wait(1)?;
                let mut gate = carrier.map(|port| port.acquire_wait(1)).transpose()?;
                let (pcm, _) = write.bytes_mut().as_chunks_mut::<4>();
                let mask = gate.as_mut().map(|w| w.bytes_mut().as_chunks_mut::<4>().0);
                let capacity = mask.as_ref().map_or(pcm.len(), |m| pcm.len().min(m.len()));
                let count = samples.len().min(rx.input_capacity(capacity));
                let position = rx.next_pcm;
                let frames = rx.decode(&samples[..count], min_power, pcm, mask)?;
                if frames != 0 {
                    let header = rx.header(position, frames, output.mode());
                    write.publish_wait(header)?;
                    if let Some(gate) = gate {
                        gate.publish_wait(header)?;
                    }
                }
                samples = &samples[count..];
            }
        }
        output.close()?;
        if let Some(carrier) = carrier {
            carrier.close()?;
        }
        Ok(())
    }
}

signal_processor_sdk::export!(Nfm);
