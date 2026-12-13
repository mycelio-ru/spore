//! Re-encode a video file at a constant frame rate and finalize the recording.
use anyhow::{Result, ensure};
use media::{Grabber, Recorder};

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    ensure!(
        (2..=3).contains(&args.len()),
        "usage: record_file INPUT OUTPUT [FPS]"
    );
    let mut input = Grabber::open(&args[0])?;
    let mut output = match args.get(2) {
        Some(fps) => Recorder::with_frame_rate(&args[1], fps.to_string_lossy().parse()?)?,
        None => Recorder::new(&args[1])?,
    };
    let mut count = 0u64;
    while let Some(frame) = input.grab()? {
        output.record(frame)?;
        count += 1;
    }
    output.close()?;
    println!("Recorded frames: {count}");
    Ok(())
}
