//! Decode a local video to EOF using the file Grabber.
use anyhow::{Context, Result};
use media::Grabber;

fn main() -> Result<()> {
    let path = std::env::args_os()
        .nth(1)
        .context("usage: read_file FILE")?;
    let mut grabber = Grabber::open(path)?;
    let mut count = 0u64;
    while let Some(frame) = grabber.grab()? {
        if count == 0 {
            println!("First frame: {}x{} RGB8", frame.width(), frame.height());
        }
        count += 1;
    }
    println!("Decoded frames: {count}");
    Ok(())
}
