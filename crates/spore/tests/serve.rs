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
