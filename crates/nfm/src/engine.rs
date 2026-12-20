use crate::plugin::{CHANNEL_HZ, PCM_HZ, iq};
use num_complex::Complex32;
use signal_processor_sdk::{PortResult, sys::*};
use yagi::{
    filter::{FirDecimationFilter, fir::design::fir_design_kaiser},
    modem::FrequencyDemodulator,
    nco::{Nco, NcoBackend},
};

type Fir = FirDecimationFilter<Complex32, f32>;

fn low_pass(rate: u32, factor: usize, cutoff: f32, taps: usize) -> PortResult<Fir> {
    let taps =
        fir_design_kaiser(taps, cutoff / rate as f32, 60., 0.).map_err(|_| SPORE_INVALID_CONFIG)?;
    let mut fir = Fir::new(factor, &taps).map_err(|_| SPORE_INVALID_CONFIG)?;
    fir.set_scale(1. / taps.iter().sum::<f32>());
    Ok(fir)
}

pub const MODES: &[SporeMode] = &[iq(192_000), iq(2_400_000), iq(12_000_000)];

pub struct Engine {
    rate: u32,
    factor: usize,
    mixer: Nco,
    filter: Fir,
    coarse: Option<Fir>,
    fm: FrequencyDemodulator,
    partial: Vec<Complex32>,
    primed: bool,
}

impl Engine {
    pub fn new(rate: u32) -> PortResult<Self> {
        let factor = (rate / PCM_HZ) as usize;
        // A wide first stage at MHz rates keeps the narrow station filter at 240 kHz.
        let (coarse, fine_rate) = if rate > 240_000 {
            let ratio = (rate / 240_000) as usize;
            (
                Some(low_pass(rate, ratio, 60_000., 8 * ratio + 1)?),
                240_000,
            )
        } else {
            (None, rate)
        };
        let fine_ratio = (fine_rate / PCM_HZ) as usize;
        let filter = low_pass(fine_rate, fine_ratio, CHANNEL_HZ, 40 * fine_ratio + 1)?;
        Ok(Self {
            rate,
            factor,
            mixer: Nco::new(NcoBackend::InterpolatedLookupTable),
            filter,
            coarse,
            fm: FrequencyDemodulator::new(2500. / PCM_HZ as f32)
                .map_err(|_| SPORE_INVALID_CONFIG)?,
            partial: Vec::with_capacity(factor),
            primed: false,
        })
    }

    pub fn reset(&mut self, offset: f64) -> PortResult<()> {
        self.primed = false;
        self.partial.clear();
        self.filter.reset();
        if let Some(coarse) = &mut self.coarse {
            coarse.reset();
        }
        self.fm.reset().map_err(|_| SPORE_INTERNAL_ERROR)?;
        self.mixer.reset();
        self.mixer
            .set_frequency((std::f64::consts::TAU * offset / f64::from(self.rate)) as f32);
        Ok(())
    }

    pub fn partial(&self) -> usize {
        self.partial.len()
    }

    pub fn decode(
        &mut self,
        input: &[[u8; 2]],
        min_power: f32,
        pcm: &mut [[u8; 4]],
        mut carrier: Option<&mut [[u8; 4]]>,
    ) -> PortResult<usize> {
        let mut count = 0;
        for &[i, q] in input {
            let sample = Complex32::new((i as i8) as f32, (q as i8) as f32) / 128.;
            self.partial.push(self.mixer.mix_down(sample));
            self.mixer.step();
            if self.partial.len() == self.factor {
                let mut intermediate = [Complex32::default(); 5];
                let baseband = if let Some(coarse) = &mut self.coarse {
                    coarse
                        .execute_block(&self.partial, &mut intermediate)
                        .map_err(|_| SPORE_INTERNAL_ERROR)?;
                    intermediate.as_slice()
                } else {
                    self.partial.as_slice()
                };
                let iq = self
                    .filter
                    .execute(baseband)
                    .map_err(|_| SPORE_INTERNAL_ERROR)?;
                self.partial.clear();
                let audio = self.fm.demodulate(iq).map_err(|_| SPORE_INTERNAL_ERROR)?;
                let open = self.primed && iq.norm_sqr() >= min_power;
                if let Some(mask) = &mut carrier {
                    mask[count] = f32::from(open).to_ne_bytes();
                }
                let sample = if open { audio.clamp(-1., 1.) } else { 0. };
                pcm[count] = sample.to_ne_bytes();
                count += 1;
                self.primed = true;
            }
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::receiver::Receiver;
    #[test]
    fn megahertz_modes_reject_the_carrier_that_aliases_onto_the_station_after_decimation() {
        for rate in [2_400_000, 12_000_000] {
            let mut rx = Receiver::new(rate).unwrap();
            let factor = (rate / PCM_HZ) as usize;
            let data: Vec<_> = (0..256 * factor)
                .map(|i| {
                    let t = std::f64::consts::TAU * i as f64 / rate as f64;
                    let wanted = num_complex::Complex64::from_polar(24., t * 13_750.);
                    let alias = num_complex::Complex64::from_polar(94., t * 252_500.);
                    let z = wanted + alias;
                    [z.re.round() as i8 as u8, z.im.round() as i8 as u8]
                })
                .collect();
            let meta = SporeBlockInfo {
                mode: iq(rate),
                generation: 1,
                position: 0,
                frames: data.len() as u64,
                flags: SPORE_HAS_CENTER_HZ,
                center_hz: 433_500_000.,
                time_ns: 0,
                lost_frames: 0,
            };
            rx.begin(&meta, 433_512_500).unwrap();
            let mut out = [[0; 4]; 256];
            assert_eq!(rx.decode(&data, 0., &mut out, None).unwrap(), out.len());
            assert!(
                out[64..]
                    .iter()
                    .all(|v| (f32::from_ne_bytes(*v) - 0.5).abs() < 0.03)
            );
        }
    }
}
