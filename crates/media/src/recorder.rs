use ffmpeg_sidecar::command::FfmpegCommand;
use std::ffi::OsStr;
mod live;

/// Encode the probe's RGB frame to Matroska or publish it over RTSP/TCP.
pub fn probe(output: &OsStr, encoder: &OsStr) -> FfmpegCommand {
    let mut cmd = super::ffmpeg();
    cmd.args([
        "-n",
        "-f",
        "rawvideo",
        "-pixel_format",
        "rgb24",
        "-video_size",
        "64x48",
        "-framerate",
        "1",
        "-i",
        "pipe:0",
        "-c:v",
    ])
    .arg(encoder)
    .args(["-pix_fmt", "yuv420p"]);
    if output.as_encoded_bytes().starts_with(b"rtsp://") {
        cmd.args(["-rtsp_transport", "tcp", "-f", "rtsp"]);
    } else {
        cmd.args(["-f", "matroska"]);
    }
    cmd.arg(output);
    cmd
}

use crate::Result;
use image::Image;
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{ChildStdin, Stdio},
    sync::Arc,
    time::Instant,
};
use tempfile::NamedTempFile;

pub const DEFAULT_FPS: u32 = 25;

enum State {
    Idle,
    Writing(Session),
    Closed,
    Failed(Arc<crate::Error>),
}

enum Destination {
    File(PathBuf),
    Rtsp(String),
}

/// Blocking H.264 encoder with CFR file output or timestamped live RTSP output.
pub struct Recorder {
    output: Destination,
    interrupt: crate::Interrupt,
    fps: u32,
    state: State,
}

struct Session {
    encoder: crate::process::Process,
    stdin: Option<ChildStdin>,
    file: Option<NamedTempFile>,
    dimensions: (u32, u32),
    live: Option<live::LiveInput>,
}

impl Session {
    fn start(
        output: &Destination,
        interrupt: &crate::Interrupt,
        fps: u32,
        dimensions: (u32, u32),
        first_frame_at: Instant,
    ) -> Result<Self> {
        let (w, h) = dimensions;
        let format = if w.is_multiple_of(2) && h.is_multiple_of(2) {
            "yuv420p"
        } else {
            "yuv444p"
        };
        let mut cmd = super::ffmpeg();
        cmd.arg("-xerror");
        match output {
            Destination::File(_) => {
                cmd.args([
                    "-f",
                    "rawvideo",
                    "-pixel_format",
                    "rgb24",
                    "-video_size",
                    &format!("{w}x{h}"),
                    "-framerate",
                    &fps.to_string(),
                ]);
            }
            Destination::Rtsp(_) => live::input(&mut cmd),
        }
        cmd.args(["-i", "pipe:0", "-c:v", "libx264", "-pix_fmt", format]);
        let file = match output {
            Destination::File(path) => {
                if path.try_exists()? {
                    return Err(crate::Error::OutputExists);
                }
                let file = NamedTempFile::new_in(path.parent().ok_or(crate::Error::Directory)?)
                    .map_err(crate::Error::CreateRecording)?;
                cmd.args(["-f", "matroska", "-fd", "1", "fd:"]);
                cmd.as_inner_mut()
                    .stdout(file.as_file().try_clone()?)
                    .stderr(Stdio::inherit());
                Some(file)
            }
            Destination::Rtsp(url) => {
                live::timing(&mut cmd, fps);
                cmd.args([
                    "-preset",
                    "ultrafast",
                    "-tune",
                    "zerolatency",
                    "-g",
                    &fps.to_string(),
                    "-rtsp_transport",
                    "tcp",
                    "-f",
                    "rtsp",
                ])
                .arg(url);
                cmd.as_inner_mut()
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                None
            }
        };
        let mut child = cmd
            .as_inner_mut()
            .spawn()
            .map_err(crate::Error::StartEncoder)?;
        let mut stdin = child.stdin.take().ok_or(crate::Error::Stdin)?;
        let encoder = interrupt.attach(child)?;
        let live = match output {
            Destination::Rtsp(_) => Some(live::LiveInput::start(
                &mut stdin,
                dimensions,
                first_frame_at,
            )?),
            Destination::File(_) => None,
        };
        Ok(Self {
            stdin: Some(stdin),
            encoder,
            file,
            dimensions,
            live,
        })
    }

    fn write_frame(&mut self, frame: &Image, at: Instant) -> Result<()> {
        let stdin = self.stdin.as_mut().expect("encoder stdin open");
        if let Some(live) = &mut self.live {
            live.packet_header(stdin, frame.pixels().len(), at)?;
        }
        stdin.write_all(frame.pixels())?;
        Ok(())
    }
}

impl Recorder {
    pub fn new(path: impl AsRef<Path>) -> Result<Self> {
        Self::with_frame_rate(path, DEFAULT_FPS)
    }

    pub fn with_frame_rate(path: impl AsRef<Path>, fps: u32) -> Result<Self> {
        // Matroska timestamps in this muxer have millisecond resolution.
        if !(1..=1000).contains(&fps) {
            return Err(crate::Error::FrameRate);
        }
        if path.as_ref().file_name().is_none() {
            return Err(crate::Error::Filename);
        }
        Ok(Self {
            output: Destination::File(std::path::absolute(path)?),
            interrupt: Default::default(),
            fps,
            state: State::Idle,
        })
    }

    pub fn connect(url: &str, fps: u32, interrupt: crate::Interrupt) -> Result<Self> {
        if url.starts_with("rtsp://") {
            if !(1..=1000).contains(&fps) {
                return Err(crate::Error::FrameRate);
            }
            Ok(Self {
                output: Destination::Rtsp(url.to_owned()),
                fps,
                interrupt,
                state: State::Idle,
            })
        } else {
            let mut recorder = Self::with_frame_rate(url, fps)?;
            recorder.interrupt = interrupt;
            Ok(recorder)
        }
    }

    pub fn record(&mut self, frame: Arc<Image>) -> Result<()> {
        let dimensions = (frame.width(), frame.height());
        let at = frame.captured_at().unwrap_or_else(Instant::now);
        if matches!(self.state, State::Idle) {
            match Session::start(&self.output, &self.interrupt, self.fps, dimensions, at) {
                Ok(session) => self.state = State::Writing(session),
                Err(error) => return self.fail(error),
            }
        }
        let session = match &mut self.state {
            State::Writing(session) => session,
            State::Closed => return Err(crate::Error::Closed),
            State::Failed(reason) => return Err(crate::Error::Previous(reason.clone())),
            State::Idle => unreachable!("session started"),
        };
        if session.dimensions != dimensions {
            return Err(crate::Error::FrameChanged);
        }
        // write_all borrows the frame until its last byte is copied to the pipe.
        let result = session
            .write_frame(&frame, at)
            .map_err(|e| crate::Error::SendFrame(Box::new(e)));
        if let Err(error) = result {
            return self.fail(error);
        }
        Ok(())
    }

    pub fn close(&mut self) -> Result<()> {
        if let State::Failed(reason) = &self.state {
            return Err(crate::Error::Previous(reason.clone()));
        }
        let State::Writing(mut session) = std::mem::replace(&mut self.state, State::Closed) else {
            return Ok(());
        };
        drop(session.stdin.take());
        let result = (|| {
            let status = session.encoder.wait().map_err(crate::Error::WaitEncoder)?;
            if !status.success() {
                return Err(crate::Error::EncoderExit(status));
            }
            // Link the completed file without overwriting a competing writer.
            if let (Some(file), Destination::File(path)) = (session.file, &self.output) {
                file.persist_noclobber(path)
                    .map_err(|error| crate::Error::Publish(error.error))?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            return self.fail(error);
        }
        Ok(())
    }

    fn fail(&mut self, error: crate::Error) -> Result<()> {
        let error = Arc::new(error);
        self.state = State::Failed(error.clone());
        Err(crate::Error::Previous(error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_reports_encoder_exit_and_discards_partial_output() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("interrupted.mkv");
        let mut recorder = Recorder::new(&path)?;
        recorder.record(Arc::new(Image::from_rgb8(16, 16, vec![0; 768])?))?;
        recorder.interrupt.cancel();
        assert!(
            recorder
                .close()
                .unwrap_err()
                .to_string()
                .contains("finalize recording")
        );
        assert!(recorder.close().is_err());
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }
}
