use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout, Command},
    sync::{Mutex, OwnedMutexGuard, oneshot},
    task::JoinHandle,
    time::timeout,
};

const GRACE: Duration = Duration::from_millis(500);
const MAX_RESPONSE: u64 = 1024 * 1024;

pub(super) struct Endpoint {
    dir: PathBuf,
    command: PathBuf,
    args: Vec<String>,
    session: Arc<Mutex<Option<Session>>>,
}

pub(in crate::tools) struct Ready(OwnedMutexGuard<Option<Session>>);

struct Session {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Endpoint {
    pub(super) fn new(dir: &Path, command: &str, args: &[String]) -> Self {
        Self {
            dir: dir.into(),
            command: command.into(),
            args: args.into(),
            session: Default::default(),
        }
    }

    pub(super) fn binding(&self) -> serde_json::Value {
        serde_json::json!([
            "stdio",
            self.dir.as_os_str().as_encoded_bytes(),
            self.command.as_os_str().as_encoded_bytes(),
            self.args
        ])
    }

    fn spawn(&self) -> io::Result<Session> {
        let dir = std::env::current_dir()?.join(&self.dir);
        let mut command = Command::new(if self.command.components().count() > 1 {
            dir.join(&self.command)
        } else {
            self.command.clone()
        });
        command.current_dir(dir).args(&self.args).env_clear();
        if let Some(path) = std::env::var_os("PATH") {
            command.env("PATH", path);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let input = child.stdin.take().expect("piped stdin");
        let output = BufReader::new(child.stdout.take().expect("piped stdout"));
        let (stop, closing) = oneshot::channel();
        // Reap the child even if it exits between two requests.
        let task = tokio::spawn(async move {
            tokio::select! {
                _=child.wait()=>{},
                _=closing=>{
                    if timeout(GRACE,child.wait()).await.is_err(){
                        let _=child.kill().await;
                    }
                }
            }
        });
        Ok(Session {
            input,
            output,
            stop,
            task,
        })
    }

    pub(super) async fn reserve(&self) -> io::Result<Ready> {
        let mut slot = self.session.clone().lock_owned().await;
        if slot.as_ref().is_none_or(|s| s.task.is_finished()) {
            *slot = Some(self.spawn()?);
        }
        Ok(Ready(slot))
    }

    pub(super) async fn shutdown(&self) {
        if let Some(session) = self.session.lock().await.take() {
            session.close().await;
        }
    }
}

impl Session {
    async fn close(self) {
        drop(self.input);
        drop(self.output);
        let _ = self.stop.send(());
        let _ = self.task.await;
    }

    async fn read(&mut self, id: &Value) -> Option<Value> {
        let mut output = (&mut self.output).take(MAX_RESPONSE);
        let mut line = Vec::new();
        loop {
            line.clear();
            output.read_until(b'\n', &mut line).await.ok()?;
            if line.last() != Some(&b'\n') {
                return None;
            }
            let reply: Value = serde_json::from_slice(&line).ok()?;
            if reply["jsonrpc"] != "2.0" {
                return None;
            }
            if reply.get("id").is_none()
                && reply["method"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("notifications/"))
            {
                continue;
            }
            return (&reply["id"] == id).then_some(reply);
        }
    }

    async fn request(
        &mut self,
        request: Value,
        reply: &mut oneshot::Sender<Value>,
    ) -> Option<Value> {
        let mut bytes = request.to_string().into_bytes();
        bytes.push(b'\n');
        tokio::select! {
            biased;
            _=reply.closed()=>return None,
            result=self.input.write_all(&bytes)=>result.ok()?,
        }
        tokio::select! {
            result=self.read(&request["id"])=>result,
            _=reply.closed()=>{
                let cancel=json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":request["id"]}});
                let _=timeout(GRACE,self.input.write_all(format!("{cancel}\n").as_bytes())).await;
                None
            }
        }
    }
}

impl Ready {
    pub(super) async fn exchange(
        mut self,
        request: Value,
    ) -> Result<Value, oneshot::error::RecvError> {
        let (mut reply, result) = oneshot::channel();
        // Keep the lock through cancellation so a late reply cannot reach the next caller.
        tokio::spawn(async move {
            let session = self.0.as_mut().expect("reserved stdio session");
            if let Some(value) = session.request(request, &mut reply).await {
                let _ = reply.send(value);
            } else if let Some(session) = self.0.take() {
                drop(reply);
                session.close().await;
            }
        });
        result.await
    }
}
