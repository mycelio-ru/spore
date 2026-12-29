use crate::Result;
use ffmpeg_sidecar::command::FfmpegCommand;
use std::{io::Write, time::Instant};

const CLOCK_HZ: u32 = 90_000;

// IVF gives every RGB24 packet a PTS on the pipe to FFmpeg without repacking its pixels.
pub(super) fn input(cmd: &mut FfmpegCommand) {
    cmd.args([
        "-f",
        "ivf",
        "-c:v",
        "rawvideo",
        "-probesize",
        "32",
        "-analyzeduration",
        "1",
    ]);
}

pub(super) fn timing(cmd: &mut FfmpegCommand, fps: u32) {
    cmd.args([
        "-fps_mode",
        "passthrough",
        "-enc_time_base",
        "1:90000",
        "-x264-params",
    ])
    // zerolatency otherwise declares a fixed cadence in the H.264 stream itself.
    .arg(format!("fps={fps}/1:force-cfr=0"));
}

pub(super) struct LiveInput {
    origin: Instant,
    next_tick: u64,
}

impl LiveInput {
    pub(super) fn start(
        out: &mut impl Write,
        dimensions: (u32, u32),
        origin: Instant,
    ) -> Result<Self> {
        let width = u16::try_from(dimensions.0).map_err(crate::Error::Width)?;
        let height = u16::try_from(dimensions.1).map_err(crate::Error::Height)?;
        // FFmpeg reads each IVF packet into an AVPacket with a signed 32-bit size.
        if u64::from(width) * u64::from(height) * 3 > i32::MAX as u64 {
            return Err(crate::Error::FrameTooLarge);
        }
        let mut header = [0; 32];
        header[..4].copy_from_slice(b"DKIF");
        header[6..8].copy_from_slice(&32u16.to_le_bytes());
        header[8..12].copy_from_slice(b"RGB\x18");
        header[12..14].copy_from_slice(&width.to_le_bytes());
        header[14..16].copy_from_slice(&height.to_le_bytes());
        header[16..20].copy_from_slice(&CLOCK_HZ.to_le_bytes());
        header[20..24].copy_from_slice(&1u32.to_le_bytes());
        out.write_all(&header)?;
        Ok(Self {
            origin,
            next_tick: 0,
        })
    }

    fn ticks(&self, at: Instant) -> u64 {
        let elapsed = at.saturating_duration_since(self.origin);
        elapsed.as_secs() * u64::from(CLOCK_HZ)
            + u64::from(elapsed.subsec_nanos()) * u64::from(CLOCK_HZ) / 1_000_000_000
    }

    pub(super) fn packet_header(
        &mut self,
        out: &mut impl Write,
        size: usize,
        at: Instant,
    ) -> Result<()> {
        let mut pts = self.ticks(at);
        if pts < self.next_tick {
            // A caller can publish a cached image again or submit images out of capture order.
            pts = self.ticks(Instant::now()).max(self.next_tick);
        }
        let mut header = [0; 12];
        header[..4].copy_from_slice(&u32::try_from(size)?.to_le_bytes());
        header[4..].copy_from_slice(&pts.to_le_bytes());
        out.write_all(&header)?;
        self.next_tick = pts + 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Image;
    use std::{process::Stdio, time::Duration};

    #[test]
    fn ffmpeg_keeps_capture_intervals_after_crop_and_frame_drops() -> Result<()> {
        let start = Instant::now();
        let mut bytes = Vec::new();
        let mut live = LiveInput::start(&mut bytes, (3, 2), start)?;
        for ms in [0, 40, 200, 1240] {
            let frame = Image::from_rgb8(5, 2, [220, 60, 35].repeat(10))?
                .with_capture_time(start + Duration::from_millis(ms))
                .crop(1, 0, 3, 2)?;
            live.packet_header(
                &mut bytes,
                frame.pixels().len(),
                frame.captured_at().unwrap(),
            )?;
            bytes.extend_from_slice(frame.pixels());
        }

        let dir = tempfile::tempdir()?;
        let path = dir.path().join("live.mkv");
        let mut cmd = crate::ffmpeg();
        input(&mut cmd);
        cmd.args([
            "-i",
            "pipe:0",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv444p",
            "-tune",
            "zerolatency",
        ]);
        timing(&mut cmd, 12);
        let mut child = cmd
            .arg(&path)
            .as_inner_mut()
            .stdin(Stdio::piped())
            .spawn()?;
        child.stdin.take().unwrap().write_all(&bytes)?;
        assert!(child.wait()?.success());
        let pts = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "packet=pts_time",
                "-of",
                "csv=p=0",
            ])
            .arg(path)
            .output()?;
        assert!(pts.status.success());
        assert_eq!(
            String::from_utf8(pts.stdout)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            ["0.000000", "0.040000", "0.200000", "1.240000"]
        );
        Ok(())
    }
}
