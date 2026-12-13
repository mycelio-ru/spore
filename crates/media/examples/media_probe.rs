//! Usage: media_probe INPUT OUTPUT [ENCODER]
use anyhow::{Context, Result, ensure};
use std::{env, ffi::OsStr, io::Write, process::Output};

fn checked(stage: &str, output: Output) -> Result<Vec<u8>> {
    ensure!(
        output.status.success(),
        "{stage}: FFmpeg exited with {}",
        output.status
    );
    Ok(output.stdout)
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    ensure!(
        (2..=3).contains(&args.len()),
        "usage: media_probe INPUT OUTPUT [ENCODER]"
    );
    let encoder = args.get(2).map_or(OsStr::new("libx264"), |v| v.as_os_str());
    let rgb = checked(
        "decode input to RGB24",
        media::grabber::probe(&args[0])
            .as_inner_mut()
            .output()
            .context("start FFmpeg decoder")?,
    )?;
    ensure!(
        rgb.len() == 64 * 48 * 3,
        "decode input: incomplete RGB24 frame"
    );
    let mut cmd = media::recorder::probe(&args[1], encoder);
    let mut child = cmd.as_inner_mut().spawn().context("start FFmpeg encoder")?;
    let write = child
        .stdin
        .take()
        .context("missing encoder stdin")?
        .write_all(&rgb);
    let stage = format!("encode with {} and mux output", encoder.to_string_lossy());
    checked(
        &stage,
        child
            .wait_with_output()
            .context("wait for FFmpeg encoder")?,
    )?;
    write.context("send RGB24 frame to encoder")?;
    Ok(())
}
