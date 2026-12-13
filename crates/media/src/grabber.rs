use ffmpeg_sidecar::command::FfmpegCommand;
use std::ffi::OsStr;

/// Decode one frame at a known size to verify video input and RGB conversion.
pub fn probe(input: &OsStr) -> FfmpegCommand {
    let mut cmd = super::ffmpeg();
    if input.as_encoded_bytes().starts_with(b"rtsp://") {
        cmd.args(["-rtsp_transport", "tcp"]);
    }
    cmd.arg("-i").arg(input).args([
        "-map",
        "0:v:0",
        "-frames:v",
        "1",
        "-vf",
        "scale=64:48",
        "-pix_fmt",
        "rgb24",
        "-f",
        "rawvideo",
        "pipe:1",
    ]);
    cmd
}

use anyhow::{Context, Result, bail, ensure};
use image::Image;
use std::{
    io::{BufRead, BufReader},
    path::Path,
    process::{ChildStdout, Stdio},
    sync::Arc,
};

mod rtsp;

pub struct Grabber {
    input: Input,
    failure: Option<String>,
}

enum Input {
    File {
        child: crate::process::Process,
        frames: BufReader<ChildStdout>,
        eof: bool,
    },
    Rtsp(rtsp::Stream),
}

fn decoder(input: &OsStr, live: bool) -> FfmpegCommand {
    let mut cmd = super::ffmpeg();
    if live {
        cmd.args(["-rtsp_transport", "tcp", "-analyzeduration", "1000000"]);
    }
    cmd.args(["-xerror", "-err_detect", "explode", "-i"])
        .arg(input)
        .args([
            "-map",
            "0:v:0",
            "-fps_mode",
            "passthrough",
            "-noautoscale",
            "-pix_fmt",
            "rgb24",
            "-c:v",
            "ppm",
            "-f",
            "image2pipe",
            "pipe:1",
        ]);
    cmd.as_inner_mut().stdin(Stdio::null());
    cmd
}

impl Grabber {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::file(path.as_ref(), &crate::Interrupt::default())
    }

    fn file(path: &Path, interrupt: &crate::Interrupt) -> Result<Self> {
        let path = path.canonicalize().context("resolve video input")?;
        ensure!(path.is_file(), "expected a video file");
        let mut child = decoder(path.as_os_str(), false)
            .as_inner_mut()
            .stderr(Stdio::inherit())
            .spawn()
            .context("start FFmpeg file decoder")?;
        let frames = BufReader::new(child.stdout.take().expect("piped FFmpeg output"));
        Ok(Self {
            input: Input::File {
                child: interrupt.attach(child)?,
                frames,
                eof: false,
            },
            failure: None,
        })
    }

    pub fn connect(source: &str, interrupt: &crate::Interrupt) -> Result<Self> {
        if source.starts_with("rtsp://") {
            Ok(Self {
                input: Input::Rtsp(rtsp::Stream::new(source, interrupt.clone())),
                failure: None,
            })
        } else {
            Self::file(Path::new(source), interrupt)
        }
    }

    pub fn grab(&mut self) -> Result<Option<Arc<Image>>> {
        if let Some(message) = &self.failure {
            bail!("{message}");
        }
        let result = match &mut self.input {
            Input::Rtsp(stream) => stream.grab().map(Some),
            Input::File { child, frames, eof } => {
                if *eof {
                    return Ok(None);
                }
                let result = read_frame(frames).and_then(|frame| {
                    if frame.is_none() {
                        let status = child.wait().context("wait for FFmpeg file decoder")?;
                        ensure!(
                            status.success(),
                            "decode video input: FFmpeg exited with {status}"
                        );
                        *eof = true;
                    }
                    Ok(frame)
                });
                if result.is_err() {
                    child.stop();
                }
                result
            }
        };
        if let Err(error) = &result {
            self.failure = Some(format!("{error:#}"));
        }
        result
    }
}

// FFmpeg's P6 encoder emits three header lines followed by tightly packed RGB24.
// Consume exactly the header delimiters: the first pixel can itself be whitespace.
fn read_frame(reader: &mut impl BufRead) -> Result<Option<Arc<Image>>> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    ensure!(line == "P6\n", "invalid FFmpeg frame signature");
    line.clear();
    reader.read_line(&mut line)?;
    let (width, height) = line
        .trim_end()
        .split_once(' ')
        .context("missing FFmpeg frame dimensions")?;
    let width: u32 = width.parse()?;
    let height: u32 = height.parse()?;
    line.clear();
    reader.read_line(&mut line)?;
    ensure!(line == "255\n", "expected 8-bit FFmpeg frame");
    let len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(3))
        .context("RGB24 frame exceeds address space")?;
    ensure!(len > 0, "empty FFmpeg frame");
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(len)
        .context("allocate RGB24 frame")?;
    pixels.resize(len, 0);
    reader
        .read_exact(&mut pixels)
        .context("incomplete RGB24 frame")?;
    Ok(Some(Arc::new(Image::from_rgb8(width, height, pixels)?)))
}
