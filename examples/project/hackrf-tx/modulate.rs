//! Offline fixture generator. Read mono S16LE and write interleaved CS8 at 12 MS/s.
#[path = "../../../crates/nfm/src/modulator.rs"]
mod modulator;
use modulator::{FACTOR, HALF, Modulator, TAPS};
use std::fs::File;
use std::io::{self, BufWriter, Read, Write};

fn main() -> io::Result<()> {
    let mut bytes = Vec::new();
    io::stdin().read_to_end(&mut bytes)?;
    let frames = bytes.len() / 2;
    let mut pcm = vec![0.0; frames + 2 * HALF];
    for (i, &sample) in bytes.as_chunks::<2>().0.iter().enumerate() {
        pcm[HALF + i] = f64::from(i16::from_le_bytes(sample)) / 32768.0;
    }

    let mut iq = BufWriter::new(File::create("voice.sigmf-data")?);
    let mut reference = BufWriter::new(File::create("voice.f32")?);
    let mut tx = Modulator::new();
    for (i, samples) in pcm.windows(TAPS).enumerate() {
        let mut block = [0u8; 2 * FACTOR];
        let voice = tx.encode(samples, frames - i, &mut block);
        reference.write_all(&voice.to_ne_bytes())?;
        iq.write_all(&block)?;
    }
    reference.flush()?;
    iq.flush()
}
