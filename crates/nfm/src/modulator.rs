//! Speech filter and baseband NFM modulator shared with the offline reference generator.
use std::f64::consts::{PI, TAU};

pub const PCM_HZ: usize = 48_000;
pub const IQ_HZ: usize = 12_000_000;
pub const FACTOR: usize = IQ_HZ / PCM_HZ;
pub const FADE: usize = PCM_HZ / 100; // 10 ms in PCM frames
pub const HALF: usize = 192;
pub const TAPS: usize = 2 * HALF + 1;

pub struct Modulator {
    taps: [f64; TAPS],
    previous: f64,
    phase: f64,
    attack: usize,
}

impl Modulator {
    pub fn new() -> Self {
        // Symmetric 220–3000 Hz bandpass with a Hann window.
        let taps = std::array::from_fn(|i| {
            let k = i as f64 - HALF as f64;
            let window = 0.5 + 0.5 * (PI * k / HALF as f64).cos();
            let lowpass = |hz: f64| {
                if k == 0.0 {
                    2.0 * hz / PCM_HZ as f64
                } else {
                    (TAU * hz * k / PCM_HZ as f64).sin() / (PI * k)
                }
            };
            window * (lowpass(3000.0) - lowpass(220.0))
        });
        Self {
            taps,
            previous: 0.,
            phase: 0.,
            attack: 0,
        }
    }

    /// Encode the middle sample. Only the next FADE frames matter for the trailing envelope.
    pub fn encode(&mut self, samples: &[f64], remaining: usize, dst: &mut [u8; 2 * FACTOR]) -> f32 {
        let filtered: f64 = samples.iter().zip(&self.taps).map(|(x, h)| x * h).sum();
        let voice = (0.88 * (4.0 * filtered).tanh()) as f32;
        let fade = FADE * FACTOR;
        let tail = remaining.min(FADE + 1) * FACTOR;
        for (j, pair) in dst.chunks_exact_mut(2).enumerate() {
            let t = (j as f64 + 0.5) / FACTOR as f64;
            let value = self.previous + (f64::from(voice) - self.previous) * t;
            self.phase += TAU * 2500.0 / IQ_HZ as f64 * value;
            let edge = (self.attack + j).min(tail - 1 - j).min(fade);
            let amplitude = if edge == fade {
                76.0
            } else {
                38.0 * (1.0 - (PI * (edge as f64 / fade as f64)).cos())
            };
            let (q, i) = self.phase.sin_cos();
            pair[0] = (amplitude * i).round() as i8 as u8;
            pair[1] = (amplitude * q).round() as i8 as u8;
        }
        self.attack = (self.attack + FACTOR).min(fade);
        self.previous = f64::from(voice);
        voice
    }
}
