use std::{
    process::{Output, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Command,
    time::timeout,
};

/// Startup failures exit on their own. An idle server must wait for SIGINT.
pub async fn until_idle(command: &mut Command, limit: Duration) -> Output {
    let mut child = command
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut errors = child.stderr.take().unwrap();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let run = async {
        loop {
            let from = stdout.len();
            if reader.read_until(b'\n', &mut stdout).await.unwrap() == 0 {
                let status = child.wait().await.unwrap();
                assert!(!status.success(), "serve exited before reaching idle");
                return status;
            }
            if String::from_utf8_lossy(&stdout[from..]).contains("Runtime idle") {
                break;
            }
        }
        assert!(
            timeout(Duration::from_millis(100), child.wait())
                .await
                .is_err(),
            "idle server exited"
        );
        assert!(
            Command::new("kill")
                .args(["-INT", &child.id().unwrap().to_string()])
                .status()
                .await
                .unwrap()
                .success()
        );
        reader.read_to_end(&mut stdout).await.unwrap();
        child.wait().await.unwrap()
    };
    let (status, read) = timeout(limit, async {
        tokio::join!(run, errors.read_to_end(&mut stderr))
    })
    .await
    .expect("timed out waiting for idle or SIGINT shutdown");
    read.unwrap();
    Output {
        status,
        stdout,
        stderr,
    }
}
