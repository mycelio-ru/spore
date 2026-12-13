use anyhow::{Context, Result, ensure};
use image::Image;
use media::{Grabber, Recorder};
use std::{fs, process::Command, sync::Arc};

fn frame(width: u32, height: u32, rgb: [u8; 3]) -> Result<Arc<Image>> {
    Ok(Arc::new(Image::from_rgb8(
        width,
        height,
        rgb.repeat(width as usize * height as usize),
    )?))
}

#[test]
fn round_trip_including_delayed_frames_and_timestamps() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (width, height, fps) in [(32, 24, 25), (33, 19, 7)] {
        let path = dir.path().join(format!("{fps}.mkv"));
        let mut recorder = if fps == 25 {
            Recorder::new(&path)?
        } else {
            Recorder::with_frame_rate(&path, fps)?
        };
        let colors: Vec<_> = (0..10)
            .map(|i| [20 + i * 20, 180 - i * 12, 32 + i * 8])
            .collect();
        for &color in &colors {
            let input = frame(width, height, color)?;
            let held = Arc::downgrade(&input);
            recorder.record(input)?;
            assert!(held.upgrade().is_none());
            assert!(recorder.record(frame(width + 1, height, color)?).is_err());
        }
        assert!(!path.exists());
        recorder.close()?;
        recorder.close()?;
        assert!(recorder.record(frame(width, height, colors[0])?).is_err());

        let mut grabber = Grabber::open(&path)?;
        for color in &colors {
            let image = grabber.grab()?.context("early EOF")?;
            assert_eq!((image.width(), image.height()), (width, height));
            for pixel in image.pixels().chunks_exact(3) {
                assert!(
                    pixel.iter().zip(color).all(|(a, b)| a.abs_diff(*b) <= 6),
                    "{pixel:?} != {color:?}"
                );
            }
        }
        assert!(grabber.grab()?.is_none());
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "frame=best_effort_timestamp_time:format=duration",
                "-of",
                "json",
            ])
            .arg(path)
            .output()?;
        ensure!(probe.status.success(), "ffprobe failed");
        let data: serde_json::Value = serde_json::from_slice(&probe.stdout)?;
        for (i, frame) in data["frames"].as_array().unwrap().iter().enumerate() {
            let pts: f64 = frame["best_effort_timestamp_time"]
                .as_str()
                .unwrap()
                .parse()?;
            assert!((pts - i as f64 / fps as f64).abs() <= 0.001);
        }
        let duration: f64 = data["format"]["duration"].as_str().unwrap().parse()?;
        assert!((duration - colors.len() as f64 / fps as f64).abs() <= 1.0 / fps as f64);
    }
    Ok(())
}

#[test]
fn empty_close_failures_and_abandoned_recordings() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("record.mkv");
    let image = frame(16, 16, [42; 3])?;
    assert!(Recorder::with_frame_rate(&path, 0).is_err());
    Recorder::new(&path)?.close()?;
    assert!(!path.exists());
    let mut missing = Recorder::new(dir.path().join("missing/video.mkv"))?;
    assert!(missing.record(image.clone()).is_err());
    assert!(missing.close().is_err());

    let mut abandoned = Recorder::new(&path)?;
    abandoned.record(image.clone())?;
    drop(abandoned);
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);

    let mut competing = Recorder::new(&path)?;
    competing.record(image)?;
    fs::write(&path, b"existing recording")?;
    let reason = competing.close().unwrap_err().to_string();
    assert!(reason.contains("publish completed recording"));
    assert!(competing.close().is_err());
    assert_eq!(fs::read(path)?, b"existing recording");
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}
