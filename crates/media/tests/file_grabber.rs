use anyhow::{Context, Result, ensure};
use media::Grabber;
use std::{
    fs,
    path::Path,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

fn encode(directory: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("ffmpeg")
        .current_dir(directory)
        .args(["-nostdin", "-v", "error"])
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "create test video: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn file_frames_and_terminal_states() -> Result<()> {
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let dir = std::env::temp_dir().join(format!("spore-grabber-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir)?;
    let result = check_files(&dir);
    fs::remove_dir_all(&dir)?;
    result
}

fn check_files(dir: &Path) -> Result<()> {
    // Odd dimensions expose padding mistakes. Distinct rows, channels and frames
    // catch stride, RGB/BGR and presentation-order regressions.
    let mut frames = Vec::new();
    for i in 0..8 {
        let mut pixels = Vec::new();
        for y in 0..19 {
            for x in 0..33 {
                pixels.extend_from_slice(&[10 + i * 24, 20 + y * 8, 30 + x * 5]);
            }
        }
        frames.push(pixels);
    }
    fs::write(dir.join("input.rgb"), frames.concat())?;
    encode(
        dir,
        &[
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-video_size",
            "33x19",
            "-framerate",
            "8",
            "-i",
            "input.rgb",
            "-c:v",
            "libx264rgb",
            "-qp",
            "1",
            "-x264-params",
            "bframes=2:b-adapt=0:scenecut=0",
            "ordered.mkv",
        ],
    )?;
    let mut grabber = Grabber::open(dir.join("ordered.mkv"))?;
    let mut retained = None;
    for expected in &frames {
        let actual = grabber.grab()?.context("early EOF")?;
        assert_eq!((actual.width(), actual.height()), (33, 19));
        assert_eq!(actual.pixels().len(), expected.len());
        assert!(
            actual
                .pixels()
                .iter()
                .zip(expected)
                .all(|(a, b)| a.abs_diff(*b) <= 3)
        );
        retained.get_or_insert_with(|| actual.clone());
    }
    assert!(grabber.grab()?.is_none());
    assert!(grabber.grab()?.is_none());
    assert!(
        retained
            .unwrap()
            .pixels()
            .iter()
            .zip(&frames[0])
            .all(|(a, b)| a.abs_diff(*b) <= 3)
    );

    encode(
        dir,
        &[
            "-f",
            "lavfi",
            "-i",
            "color=size=32x32",
            "-frames:v",
            "0",
            "-c:v",
            "rawvideo",
            "-pix_fmt",
            "bgr24",
            "empty.avi",
        ],
    )?;
    let mut empty = Grabber::open(dir.join("empty.avi"))?;
    assert!(empty.grab()?.is_none());
    assert!(empty.grab()?.is_none());

    encode(
        dir,
        &["-f", "lavfi", "-i", "anullsrc", "-t", "0.1", "audio.wav"],
    )?;
    fs::write(dir.join("damaged.mkv"), b"broken container")?;
    for name in ["audio.wav", "damaged.mkv"] {
        let mut bad = Grabber::open(dir.join(name))?;
        let error = bad.grab().unwrap_err().to_string();
        assert!(error.contains("decode video input"), "{error}");
        assert_eq!(bad.grab().unwrap_err().to_string(), error);
    }
    Ok(())
}
