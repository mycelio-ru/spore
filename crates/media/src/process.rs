use crate::Result;
use ffmpeg_sidecar::command::FfmpegCommand;
use std::{
    process::{Child, ExitStatus},
    sync::{Arc, Condvar, Mutex, Weak},
    time::Duration,
};

pub(crate) fn ffmpeg() -> FfmpegCommand {
    let mut command = FfmpegCommand::new_with_path("ffmpeg");
    command.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
    command
}

#[derive(Default)]
struct State {
    cancelled: bool,
    child: Weak<Mutex<Option<Child>>>,
}

/// One cancellation token per session, including the interval before FFmpeg starts.
#[derive(Clone, Default)]
pub struct Interrupt(Arc<Signal>);

#[derive(Default)]
struct Signal {
    state: Mutex<State>,
    changed: Condvar,
}
impl Interrupt {
    pub fn cancel(&self) {
        let mut state = self.0.state.lock().unwrap();
        state.cancelled = true;
        self.0.changed.notify_all();
        if let Some(child) = state.child.upgrade() {
            if let Some(child) = child.lock().unwrap().as_mut() {
                let _ = child.kill();
            }
        }
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.0.state.lock().unwrap().cancelled {
            return Err(crate::Error::Cancelled);
        }
        Ok(())
    }

    pub(crate) fn delay(&self, duration: Duration) -> Result<()> {
        let state = self.0.state.lock().unwrap();
        let (state, _) = self
            .0
            .changed
            .wait_timeout_while(state, duration, |s| !s.cancelled)
            .unwrap();
        if state.cancelled {
            return Err(crate::Error::Cancelled);
        }
        Ok(())
    }

    pub(crate) fn attach(&self, child: Child) -> Result<Process> {
        let process = Process(Arc::new(Mutex::new(Some(child))));
        let mut state = self.0.state.lock().unwrap();
        if state.cancelled {
            return Err(crate::Error::Cancelled);
        }
        state.child = Arc::downgrade(&process.0);
        Ok(process)
    }
}

pub(crate) struct Process(Arc<Mutex<Option<Child>>>);
impl Process {
    pub fn wait(&self) -> std::io::Result<ExitStatus> {
        loop {
            if let Some(status) = self
                .0
                .lock()
                .unwrap()
                .as_mut()
                .expect("active process")
                .try_wait()?
            {
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    pub fn stop(&self) {
        let child = self.0.lock().unwrap().take();
        if let Some(mut child) = child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        self.stop();
    }
}
