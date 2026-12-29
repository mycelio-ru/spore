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

use crate::Result;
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
    failure: Option<Arc<crate::Error>>,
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
        let path = path.canonicalize().map_err(crate::Error::Resolve)?;
        if !path.is_file() {
            return Err(crate::Error::NotFile);
        }
        let mut child = decoder(path.as_os_str(), false)
            .as_inner_mut()
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(crate::Error::StartDecoder)?;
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
            return Err(crate::Error::Previous(message.clone()));
        }
        let result = match &mut self.input {
            Input::Rtsp(stream) => stream.grab().map(Some),
            Input::File { child, frames, eof } => {
                if *eof {
                    return Ok(None);
                }
                let result = read_frame(frames).and_then(|frame| {
                    if frame.is_none() {
                        let status = child.wait().map_err(crate::Error::WaitDecoder)?;
                        if !status.success() {
                            return Err(crate::Error::DecoderExit(status));
                        }
                        *eof = true;
                    }
                    Ok(frame.map(Arc::new))
                });
                if result.is_err() {
                    child.stop();
                }
                result
            }
        };
        result.map_err(|error| {
            let error = Arc::new(error);
            self.failure = Some(error.clone());
            crate::Error::Previous(error)
        })
    }
}

// FFmpeg's P6 encoder emits three header lines followed by tightly packed RGB24.
// Consume exactly the header delimiters: the first pixel can itself be whitespace.
fn read_frame(reader: &mut impl BufRead) -> Result<Option<Image>> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    if !(line == "P6\n") {
        return Err(crate::Error::Signature);
    }
    line.clear();
    reader.read_line(&mut line)?;
    let (width, height) = line
        .trim_end()
        .split_once(' ')
        .ok_or(crate::Error::Dimensions)?;
    let width: u32 = width.parse()?;
    let height: u32 = height.parse()?;
    line.clear();
    reader.read_line(&mut line)?;
    if !(line == "255\n") {
        return Err(crate::Error::BitDepth);
    }
    let len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(3))
        .ok_or(crate::Error::Overflow)?;
    if len == 0 {
        return Err(crate::Error::EmptyFrame);
    }
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(len)
        .map_err(crate::Error::Allocation)?;
    pixels.resize(len, 0);
    reader
        .read_exact(&mut pixels)
        .map_err(crate::Error::IncompleteFrame)?;
    Ok(Some(Image::from_rgb8(width, height, pixels)?))
}
