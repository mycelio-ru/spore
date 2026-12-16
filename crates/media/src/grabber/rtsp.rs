use super::{decoder, read_frame};
use crate::{Interrupt, process::Process};
use anyhow::{Context, Result, bail};
use image::Image;
use std::{
    ffi::OsStr,
    io::{self, BufRead, BufReader},
    process::Stdio,
    sync::{Arc, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const ATTEMPT: Duration = Duration::from_secs(8);
const BUDGET: Duration = Duration::from_secs(25);
const INITIAL_DELAY: Duration = Duration::from_millis(250);
const MAX_DELAY: Duration = Duration::from_secs(2);

pub(super) struct Stream {
    source: String,
    interrupt: Interrupt,
    connection: Option<Connection>,
}

impl Stream {
    pub(super) fn new(source: &str, interrupt: Interrupt) -> Self {
        Self {
            source: source.into(),
            interrupt,
            connection: None,
        }
    }

    pub(super) fn grab(&mut self) -> Result<Arc<Image>> {
        let deadline = Instant::now() + BUDGET;
        let mut delay = INITIAL_DELAY;
        let mut last_cause = "no complete video frame received";
        loop {
            self.interrupt.check()?;
            if Instant::now() >= deadline {
                bail!("RTSP reconnect budget exhausted (25s): {last_cause}");
            }
            if self.connection.is_none() {
                self.connection = Some(Connection::open(&self.source, &self.interrupt)?);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let connection = self.connection.as_ref().unwrap();
            let fallback = match connection.frames.recv_timeout(remaining.min(ATTEMPT)) {
                Ok(frame) => {
                    self.interrupt.check()?;
                    return Ok(frame);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => "timed out waiting for a video frame",
                Err(mpsc::RecvTimeoutError::Disconnected) => "stream ended before a complete frame",
            };
            // Unblock both pipe readers and reap the old process before opening another.
            last_cause = self
                .connection
                .take()
                .unwrap()
                .finish(&self.interrupt)?
                .unwrap_or(fallback);
            self.interrupt
                .delay(delay.min(deadline.saturating_duration_since(Instant::now())))?;
            delay = (delay * 2).min(MAX_DELAY);
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            let _ = connection.finish(&self.interrupt);
        }
    }
}

struct Connection {
    child: Process,
    frames: mpsc::Receiver<Arc<Image>>,
    reader: JoinHandle<Result<()>>,
    diagnostics: JoinHandle<Failure>,
}

impl Connection {
    fn open(source: &str, interrupt: &Interrupt) -> Result<Self> {
        let mut child = decoder(OsStr::new(source), true)
            .as_inner_mut()
            .stderr(Stdio::piped())
            .spawn()
            .context("start RTSP decoder")?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let child = interrupt.attach(child)?;
        let diagnostics = thread::Builder::new()
            .name("rtsp-status".into())
            .spawn(move || {
                let mut failure = Failure::Transport(None);
                for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
                    failure.observe(&String::from_utf8_lossy(&line));
                }
                failure
            })?;
        let (send, frames) = mpsc::sync_channel(0);
        let reader = thread::Builder::new()
            .name("rtsp-frames".into())
            .spawn(move || {
                let mut output = BufReader::new(stdout);
                while let Some(frame) = read_frame(&mut output)? {
                    let frame = Arc::new(frame.with_capture_time(Instant::now()));
                    if send.send(frame).is_err() {
                        break;
                    }
                }
                Ok(())
            })?;
        Ok(Self {
            child,
            frames,
            reader,
            diagnostics,
        })
    }

    fn finish(self, interrupt: &Interrupt) -> Result<Option<&'static str>> {
        drop(self.frames);
        self.child.stop();
        let read = self
            .reader
            .join()
            .map_err(|_| anyhow::anyhow!("RTSP frame reader stopped"))?;
        let failure = self
            .diagnostics
            .join()
            .map_err(|_| anyhow::anyhow!("RTSP diagnostic reader stopped"))?;
        interrupt.check()?;
        let cause = match failure {
            Failure::Authorization => bail!("RTSP authentication or authorization failed"),
            Failure::Format => bail!("unsupported or invalid RTSP video format"),
            Failure::Transport(cause) => cause,
        };
        if let Err(error) = read {
            // A disconnect can split the last PPM frame.
            if !error
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::UnexpectedEof)
            {
                return Err(error.context("read RTSP frame"));
            }
        }
        Ok(cause)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Failure {
    Transport(Option<&'static str>),
    Authorization,
    Format,
}

impl Failure {
    // FFmpeg exposes protocol failures through stderr. Keep only the category:
    // diagnostics can include the endpoint and embedded credentials.
    fn observe(&mut self, line: &str) {
        let line = line.to_ascii_lowercase();
        // libavformat can print "415Unsupported Media Type" without a space.
        let status = line
            .split_once(" failed: ")
            .and_then(|(_, rest)| rest.get(..3));
        if matches!(status, Some("401" | "403"))
            || line.contains("server returned 401 unauthorized")
            || line.contains("server returned 403 forbidden")
        {
            *self = Self::Authorization;
        } else if matches!(self, Self::Transport(_))
            && (matches!(status, Some("415" | "461"))
                || [
                    "invalid data found when processing input",
                    "matches no streams",
                    "decoder not found",
                    "unknown decoder",
                    "unsupported codec",
                    "error while decoding",
                ]
                .iter()
                .any(|message| line.contains(message)))
        {
            *self = Self::Format;
        } else if let Self::Transport(cause) = self {
            for reason in [
                "no route to host",
                "network is unreachable",
                "connection refused",
                "connection timed out",
            ] {
                if line.contains(reason) {
                    *cause = Some(reason);
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_the_transport_reason_from_ffmpeg() {
        let mut failure = Failure::Transport(None);
        failure.observe("Connection to tcp://camera:554 failed: No route to host");
        failure.observe("Error opening input file rtsp://user:pass@camera/live");
        assert!(matches!(
            failure,
            Failure::Transport(Some("no route to host"))
        ));
        failure.observe("method DESCRIBE failed: 401 Unauthorized");
        assert!(matches!(failure, Failure::Authorization));
    }
}
