mod support;
use std::path::Path;
use std::process::Output;
use std::time::Duration;
use tokio::process::Command;

async fn serve(config: &str) -> Output {
    let output = run_server(config).await;
    let log = String::from_utf8_lossy(&output.stdout);
    assert!(
        !log.contains("retry=false"),
        "unexpected instance failure: {log}"
    );
    output
}

async fn run_server(config: &str) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_spore"));
    command
        .kill_on_drop(true)
        .env("NO_COLOR", "1")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"))
        .args(["serve", "--config", config]);
    support::until_idle(&mut command, Duration::from_secs(15)).await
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
async fn invalid_database_settings_fail_before_startup_and_hide_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    for (endpoint, diagnostic) in [
        (
            "'ws://probe:secret-marker@localhost'",
            "database 'vehicles': endpoint",
        ),
        ("'ws://probe:secret-marker@localhost' ?", "line 5"),
    ] {
        std::fs::write(
            &config,
            format!(
                "[logging]\n[[database]]\nid='vehicles'\nmode='external'\nendpoint={endpoint}\n"
            ),
        )
        .unwrap();
        let output = serve(config.to_str().unwrap()).await;
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(error.contains(diagnostic), "{error}");
        assert!(!error.contains("secret-marker"));
        assert!(output.stdout.is_empty());
    }
}

#[tokio::test]
async fn rejected_module_reports_failure_and_server_waits_for_shutdown() {
    let output = run_server("executor/failure.toml").await;
    assert!(output.status.success());
    let log = String::from_utf8_lossy(&output.stdout);
    assert_eq!(log.matches("Starting instance").count(), 2, "{log}");
    assert!(
        log.contains("worker failed")
            && log.contains("group 'broken'")
            && log.contains("retry=false"),
        "{log}"
    );
}

#[tokio::test]
async fn idle_server_does_not_execute_registered_modules() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        dir.path().join("app.js"),
        "throw Error('unexpected launch')",
    )
    .unwrap();
    for module in ["", "[[module]]\nname='app'\nentrypoint='app.js'"] {
        std::fs::write(&config, format!("[logging]\nlevel='info'\n{module}")).unwrap();
        let output = serve(config.to_str().unwrap()).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(
            !log.contains("Starting instance") && !log.contains("unexpected launch"),
            "{log}"
        );
    }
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

#[cfg(unix)]
#[tokio::test]
async fn pipe_routes_all_branches_and_sigint_interrupts_backpressure() {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};

    let mut child = Command::new(env!("CARGO_BIN_EXE_spore"))
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"))
        .args(["serve", "--config", "channel/pipe.toml"])
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            if line.contains("pipe waiting on full baz") {
                return;
            }
        }
        panic!("pipe probe exited before confirming delivery");
    })
    .await
    .unwrap();
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().unwrap().to_string()])
            .status()
            .await
            .unwrap()
            .success()
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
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
    let bytes = include_bytes!("../../../examples/project/cropper/asset/grid.jpg");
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
    let run = run_server(config.to_str().unwrap()).await;
    assert!(run.status.success());
    let log = String::from_utf8_lossy(&run.stdout);
    assert!(
        log.contains("abort this instance") && log.contains("retry=false"),
        "{log}"
    );
    assert!(!failed.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 4);
}

#[tokio::test]
async fn unusable_onnx_library_returns_a_startup_error() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/inference");
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing-runtime");
    let invalid = dir.path().join("invalid-runtime");
    std::fs::write(&invalid, b"not a shared library").unwrap();
    for path in [missing, invalid] {
        let run = tokio::time::timeout(
            Duration::from_secs(10),
            Command::new(env!("CARGO_BIN_EXE_spore"))
                .kill_on_drop(true)
                .current_dir(&example)
                .env("ORT_DYLIB_PATH", &path)
                .arg("serve")
                .output(),
        )
        .await
        .expect("ONNX Runtime initialization hung")
        .unwrap();
        let error = String::from_utf8_lossy(&run.stderr);
        assert!(run.status.code().is_some_and(|code| code != 0), "{error}");
        assert!(
            error.contains("double_cpu") && error.contains(path.to_str().unwrap()),
            "{error}"
        );
    }
}

#[tokio::test]
async fn cpu_inference_example_checks_both_inputs_in_two_instances() {
    let config =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/inference/config.toml");
    let output = serve(config.to_str().unwrap()).await;
    let log = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{log}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(log.matches("Loaded CPU model").count(), 1, "{log}");
    for message in [
        "double_cpu/dense: 2, 4, 6",
        "double_cpu/column: 6, -4, 1",
        "Instance completed",
    ] {
        assert_eq!(log.matches(message).count(), 2, "{log}");
    }
}

#[tokio::test]
async fn unavailable_cuda_device_fails_before_an_idle_group_starts() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/inference");
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(
        example.join("model/double.onnx"),
        dir.path().join("double.onnx"),
    )
    .unwrap();
    std::fs::copy(example.join("src/check.js"), dir.path().join("check.js")).unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        r#"
[logging]
level = "info"
[[model]]
id = "missing_gpu"
engine = "onnxruntime"
provider = "cuda"
device_id = 32767
path = "double.onnx"
[[module]]
name = "check"
entrypoint = "check.js"
[[instance]]
id = "idle"
module = "check"
[[instance.scheduler]]
min = 0
max = 1
"#,
    )
    .unwrap();
    let run = serve(config.to_str().unwrap()).await;
    let error = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.code().is_some_and(|code| code != 0), "{error}");
    for detail in ["missing_gpu", "double.onnx", "CUDA", "device_id=32767"] {
        assert!(error.contains(detail), "{error}");
    }
    assert!(!String::from_utf8_lossy(&run.stdout).contains("Starting instance"));
}

#[tokio::test]
async fn model_loading_is_atomic_even_for_idle_groups() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/project/inference/model/double.onnx");
    std::fs::copy(fixture, dir.path().join("double.onnx")).unwrap();
    std::fs::write(
        dir.path().join("main.js"),
        "console.log('model startup marker');",
    )
    .unwrap();
    for (min, second_path) in [(0, "missing.onnx"), (1, "missing.onnx"), (2, "double.onnx")] {
        std::fs::write(
            &config,
            format!(
                r#"
[logging]
level = "info"
[[model]]
id = "a"
engine = "onnxruntime"
path = "double.onnx"
[[model]]
id = "b"
engine = "onnxruntime"
path = "{second_path}"
[[module]]
name = "worker"
entrypoint = "main.js"
[[instance]]
id = "worker"
module = "worker"
[[instance.scheduler]]
min = {min}
max = 2
"#
            ),
        )
        .unwrap();
        let output = serve(config.to_str().unwrap()).await;
        let log = String::from_utf8_lossy(&output.stdout);
        let error = String::from_utf8_lossy(&output.stderr);
        if second_path == "missing.onnx" {
            assert!(output.status.code().is_some_and(|code| code != 0));
            assert!(
                error.contains("model 'b'")
                    && error.contains("missing.onnx")
                    && error.contains("does not exist"),
                "{error}"
            );
            assert_eq!(log.matches("Loaded CPU model").count(), 1, "{log}");
            assert!(
                !log.contains("Starting instance") && !log.contains("model startup marker"),
                "{log}"
            );
        } else {
            assert!(output.status.success(), "{error}");
            assert_eq!(log.matches("Loaded CPU model").count(), 2, "{log}");
            assert_eq!(log.matches("model startup marker").count(), 2, "{log}");
        }
    }
}

#[tokio::test]
#[ignore = "requires examples/project/database/compose.yaml"]
async fn boa_database_external_contract() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let port = std::env::var("SPORE_DB_TEST_PORT").unwrap_or_else(|_| "18000".into());
    let password = std::env::var("SPORE_DB_TEST_PASSWORD").unwrap();
    let password = toml::Value::String(password);
    let name = format!(
        "boa_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    std::fs::write(
        dir.path().join("client.js"),
        include_str!("fixtures/database/client.js"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("peer.js"),
        include_str!("fixtures/database/peer.js"),
    )
    .unwrap();
    std::fs::write(
        &config,
        format!(
            r#"
[logging]
level="info"
[[volume]]
id="backup"
path="."
[[volume]]
id="readonly"
path="."
read_only=true
[runtime]
module_dir="."
[[database]]
id="test"
mode="external"
endpoint="ws://127.0.0.1:{port}"
namespace="spore_tests"
database="{name}"
[[database]]
id="other"
mode="external"
endpoint="ws://127.0.0.1:{port}"
namespace="spore_tests"
database="{name}_other"
[[channel]]
id="ready"
publish = true
capacity=1
[[module]]
name="peer"
entrypoint="peer.js"
[[instance]]
id="peer"
module="peer"
[[instance.scheduler]]
min=1
max=1
restart = {{ policy = "on_failure", delay = '0ms', max_retries = 1 }}
[[module]]
name="client"
entrypoint="client.js"
[[instance]]
id="client"
module="client"
[[instance.vars]]
password={password}
database="{name}"
port={port}
[[instance.scheduler]]
min=1
max=1
restart = {{ policy = "never" }}
"#
        ),
    )
    .unwrap();
    let output = serve(config.to_str().unwrap()).await;
    let log = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success()
            && log.contains("database contract completed")
            && log.contains("database peer restarted"),
        "{log}"
    );
}

#[tokio::test]
async fn idle_database_groups_validate_credentials_before_start() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        dir.path().join("main.js"),
        "throw Error('started idle group')",
    )
    .unwrap();
    std::fs::write(
        &config,
        r#"
[logging]
[runtime]
module_dir="."
[[database]]
id="idle"
mode="external"
endpoint="ws://127.0.0.1:1"
username="${SPORE_DB_IDLE_TEST_USER}"
password="${SPORE_DB_IDLE_TEST_PASS}"
[[module]]
name="idle"
entrypoint="main.js"
[[instance]]
id="idle"
module="idle"
[[instance.scheduler]]
min=0
max=1
"#,
    )
    .unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_spore"))
        .env_remove("SPORE_DB_IDLE_TEST_USER")
        .env("SPORE_DB_IDLE_TEST_PASS", "test-only")
        .args(["serve", "--config"])
        .arg(config)
        .output()
        .await
        .unwrap();
    let error = String::from_utf8_lossy(&run.stderr);
    assert!(
        !run.status.success()
            && error.contains("database.username")
            && error.contains("SPORE_DB_IDLE_TEST_USER"),
        "{error}"
    );
    assert!(!String::from_utf8_lossy(&run.stdout).contains("Starting instance"));
}

#[tokio::test]
#[ignore = "requires examples/project/database/compose.yaml"]
async fn boa_database_reconnect_and_stop() {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader, copy_bidirectional};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::oneshot;

    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let server_port: u16 = std::env::var("SPORE_DB_TEST_PORT")
        .unwrap_or_else(|_| "18000".into())
        .parse()
        .unwrap();
    let proxy = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = proxy.local_addr().unwrap().port();
    let password = toml::Value::String(std::env::var("SPORE_DB_TEST_PASSWORD").unwrap());
    let name = format!(
        "life_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    std::fs::write(
        dir.path().join("main.js"),
        include_str!("fixtures/database/lifecycle.js"),
    )
    .unwrap();
    let settings = format!(
        r#"
[logging]
level="info"
[runtime]
module_dir="."
[[database]]
id="test"
mode="external"
endpoint="ws://127.0.0.1:{port}"
namespace="spore_tests"
database="{name}"
[[module]]
name="client"
entrypoint="main.js"
[[instance]]
id="client"
module="client"
[[instance.vars]]
password={password}
database="{name}"
verify=false
[[instance.scheduler]]
min=1
max=1
restart = {{ policy = "never" }}
"#
    );
    std::fs::write(&config, &settings).unwrap();
    let (disconnect, cut) = oneshot::channel::<()>();
    let relay = tokio::spawn(async move {
        let (mut client, _) = proxy.accept().await.unwrap();
        let mut server = TcpStream::connect(("127.0.0.1", server_port))
            .await
            .unwrap();
        tokio::select! {
            _ = cut => {}
            _ = copy_bidirectional(&mut client, &mut server) => panic!("test connection ended before cut"),
        }
        drop((client, server));
        // Reconnect, then allow a second process to inspect the committed state.
        for _ in 0..2 {
            let (mut client, _) = proxy.accept().await.unwrap();
            let mut server = TcpStream::connect(("127.0.0.1", server_port))
                .await
                .unwrap();
            let _ = copy_bidirectional(&mut client, &mut server).await;
        }
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_spore"))
        .kill_on_drop(true)
        .args(["serve", "--config"])
        .arg(&config)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut disconnect = Some(disconnect);
    tokio::time::timeout(Duration::from_secs(15), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            if line.contains("disconnect test socket") {
                disconnect.take().unwrap().send(()).unwrap();
            }
            if line.contains("waiting for stop") {
                let sent = Command::new("kill")
                    .args(["-INT", &child.id().unwrap().to_string()])
                    .status()
                    .await
                    .unwrap();
                assert!(sent.success());
                return;
            }
        }
        panic!("child exited before waiting for stop");
    })
    .await
    .expect("test module failed to reach stop");
    let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(status.success());
    std::fs::write(&config, settings.replace("verify=false", "verify=true")).unwrap();
    let check = serve(config.to_str().unwrap()).await;
    assert!(
        check.status.success()
            && String::from_utf8_lossy(&check.stdout).contains("rollback verified"),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    tokio::time::timeout(Duration::from_secs(5), relay)
        .await
        .unwrap()
        .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn signal_graph_delivers_final_pcm_and_becomes_idle_after_eof() {
    let dir = tempfile::tempdir().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cc = std::process::Command::new("cc")
        .args(["-std=c11", "-shared", "-fPIC", "-I"])
        .arg(root.join("../signal/processor/abi/include"))
        .arg(root.join("../server/tests/fixtures/dsp/generator.c"))
        .arg("-o")
        .arg(dir.path().join("generator.so"))
        .output()
        .unwrap();
    assert!(
        cc.status.success(),
        "{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    for name in ["config.toml", "receiver.js"] {
        std::fs::copy(
            root.join("tests/fixtures/signal-graph").join(name),
            dir.path().join(name),
        )
        .unwrap();
    }
    let output = serve(dir.path().join("config.toml").to_str().unwrap()).await;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("received PCM 0.25"));
}

#[tokio::test]
async fn audit_distinguishes_policy_from_admission_without_file_details() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        dir.path().join("app.js"),
        r#"
        const volume = Volume.get("data");
        const file = volume.get("private-path");
        await file.write(new Uint8Array([42]));
        if (!volume.find().some(f => f.path === "private-path")) throw Error("missing file");
        try {
            await file.readText();
            console.log("read completed");
        } catch(e) {
            if (!(e instanceof AccessDeniedError)) throw e;
            console.log("read denied");
        }
    "#,
    )
    .unwrap();
    for (mode, audit, expected) in [
        ("strict", "all", 4),
        ("strict", "denied", 1),
        ("strict", "disabled", 0),
        ("permissive", "denied", 1),
        ("disabled", "all", 0),
    ] {
        std::fs::write(
            &config,
            format!(
                r#"
            [logging]
            level="info"
            [access]
            mode="{mode}"
            audit="{audit}"
            [[volume]]
            id="data"
            path="."
            [[module]]
            name="app"
            entrypoint="app.js"
            [[instance]]
            id="app"
            module="app"
            [[instance.access.volume]]
            id="data"
            actions=["write","list"]
            [[instance.scheduler]]
            min=1
            max=1
            restart={{policy="never"}}
        "#
            ),
        )
        .unwrap();
        let output = serve(config.to_str().unwrap()).await;
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{log}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let admitted = mode != "strict";
        assert!(
            log.contains(if admitted {
                "read completed"
            } else {
                "read denied"
            }),
            "{log}"
        );
        assert!(!log.contains("private-path"));
        let events: Vec<_> = log
            .lines()
            .filter(|l| l.contains(" INFO access: "))
            .collect();
        assert_eq!(events.len(), expected, "{log}");
        if mode == "strict" && audit == "all" {
            for action in ["get", "write", "list", "read"] {
                let field = format!(r#"action="{action}""#);
                assert_eq!(
                    events.iter().filter(|e| e.contains(&field)).count(),
                    1,
                    "{log}"
                );
            }
        }
        for event in events {
            assert!(
                event.contains("initiator=instance:")
                    && event.contains("caller=instance:")
                    && event.contains("executor=instance:")
                    && event.contains(r#"resource="volume:data""#),
                "{event}"
            );
            if event.contains(r#"action="read""#) {
                assert!(
                    event.contains(&format!("allowed=false admitted={admitted}")),
                    "{event}"
                );
            } else {
                assert!(
                    audit == "all" && event.contains("allowed=true admitted=true"),
                    "{event}"
                );
            }
        }
    }
}
