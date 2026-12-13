use std::path::Path;
use std::process::Output;
use std::time::Duration;
use tokio::process::Command;

async fn serve(config: &str) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_spore"));
    command
        .kill_on_drop(true)
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"))
        .args(["serve", "--config", config]);
    tokio::time::timeout(Duration::from_secs(10), command.output())
        .await
        .expect("spore serve timed out")
        .unwrap()
}

#[tokio::test]
async fn two_instances_execute_the_same_module_in_isolation() {
    let output = serve("executor/config.toml").await;
    let log = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{log}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(log.matches("Instance completed").count(), 2, "{log}");
    assert_eq!(log.matches("worker started true").count(), 2, "{log}");
}

#[tokio::test]
async fn rejected_module_reports_failure_after_the_last_retry() {
    let output = serve("executor/failure.toml").await;
    assert!(!output.status.success());
    let log = String::from_utf8_lossy(&output.stdout);
    assert_eq!(log.matches("Starting instance").count(), 2, "{log}");
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("worker failed") && error.contains("group 'broken'"),
        "{error}"
    );
}

#[tokio::test]
async fn instances_exchange_messages_and_apply_backpressure() {
    let output = serve("channel/config.toml").await;
    let log = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{log}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(log.matches("Instance completed").count(), 2, "{log}");
}

#[tokio::test]
async fn restart_keeps_buffered_messages_and_removes_old_waiters() {
    let output = serve("channel/restart.toml").await;
    let log = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{log}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(log.matches("Starting instance").count(), 2, "{log}");
    assert_eq!(log.matches("Instance completed").count(), 1, "{log}");
}

#[tokio::test]
async fn fs_volumes_list_migrations_and_read_jpeg_bytes() {
    let output = serve("volume/config.toml").await;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bytes = include_bytes!("../../../examples/cropper/asset/grid.jpg");
    let log = String::from_utf8_lossy(&output.stdout);
    let header = bytes[..16]
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(",");
    assert!(log.contains(&format!("JPEG header [{header}]")), "{log}");
    let sum: u64 = bytes.iter().map(|b| u64::from(*b)).sum();
    assert!(log.contains(&format!("JPEG {} {sum}", bytes.len())));
}

#[tokio::test]
async fn fs_volumes_share_atomic_writes_and_enforce_access_mode() {
    use std::{fs, time::SystemTime};
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("spore-write-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join("data")).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/volume-write");
    for name in ["config.toml", "writer.js", "reader.js"] {
        fs::copy(fixture.join(name), dir.join(name)).unwrap();
    }
    let output = serve(dir.join("config.toml").to_str().unwrap()).await;
    fs::remove_dir_all(dir).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn js_media_sessions_finalize_and_release_on_instance_exit() {
    use std::{fs, process::Command as SystemCommand};
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let source = dir.path().join("source.mkv");
    let output = dir.path().join("output.mkv");
    let failed = dir.path().join("failed.mkv");
    assert!(
        SystemCommand::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=48x32:rate=5",
                "-frames:v",
                "5",
                "-c:v",
                "libx264"
            ])
            .arg(&source)
            .status()
            .unwrap()
            .success()
    );
    fs::write(
        &config,
        format!(
            r#"
[logging]
level = "info"
[runtime]
module_dir = "."
[[module]]
name = "media"
entrypoint = "main.js"
[[instance]]
id = "test"
module = "media"
[[instance.vars]]
source = '{}'
output = '{}'
failed = '{}'
[[instance.scheduler]]
min = 1
max = 1
restart = {{policy = "never"}}
"#,
            source.display(),
            output.display(),
            failed.display()
        ),
    )
    .unwrap();
    let js = dir.path().join("main.js");
    fs::write(
        &js,
        r#"
const g = Grabber.builder().setUrl(Instance.getVar("source")).build();
const r = Recorder.builder().setUrl(Instance.getVar("output")).setFrameRate(5).build();
if (!(r instanceof Recorder) || !(g instanceof Grabber)) throw Error("wrong native class");
const first = g.grab();
const busy = g.grab().then(() => { throw Error("accepted concurrent grab") }, () => {});
const image = await first;
await busy;
if (!(image instanceof Image)) throw Error("missing image");
await r.record(image);
for (let i = 1; i < 5; i++) await r.record(await g.grab());
if (await g.grab() !== undefined) throw Error("missing EOF");
await g.close();
await g.close();
await g.grab().then(() => { throw Error("read after close") }, () => {});
// Leave the recorder open. A normal instance exit must finalize it.
"#,
    )
    .unwrap();
    let run = serve(config.to_str().unwrap()).await;
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let probe = SystemCommand::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-count_frames",
            "-show_entries",
            "stream=width,height,nb_read_frames",
            "-of",
            "csv=p=0",
        ])
        .arg(&output)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&probe.stdout).trim(), "48,32,5");
    fs::write(
        &js,
        r#"
const g = Grabber.builder().setUrl(Instance.getVar("source")).build();
const r = Recorder.builder().setUrl(Instance.getVar("failed")).build();
await r.record(await g.grab());
throw Error("abort this instance");
"#,
    )
    .unwrap();
    let run = serve(config.to_str().unwrap()).await;
    assert!(!run.status.success());
    assert!(String::from_utf8_lossy(&run.stderr).contains("abort this instance"));
    assert!(!failed.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 4);
}
