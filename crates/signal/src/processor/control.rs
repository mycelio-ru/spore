use super::{Descriptor, Native, Plugin, PortBinding, Value, host::Host};
use crate::Result;
use signal_processor_abi::{SPORE_CANCELLED, SporeStatus};
use std::{
    collections::BTreeMap,
    ffi::CString,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
};
use tokio::sync::oneshot;

type Command = Box<dyn FnOnce(&mut Native) + Send>;
type Reply<T> = oneshot::Receiver<Result<T>>;
async fn receive<T>(reply: Reply<T>) -> Result<T> {
    reply
        .await
        .map_err(|source| crate::Error::Control(Box::new(source)))?
}

struct Control {
    plugin: Arc<Plugin>,
    queue: Option<mpsc::Sender<Command>>,
    thread: Option<thread::JoinHandle<()>>,
    transition: tokio::sync::Mutex<()>,
    current: Mutex<Option<Arc<Host>>>,
    epoch: Arc<AtomicU64>,
}
impl Control {
    fn cancel(&self, status: SporeStatus, detach: bool) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        let mut current = self.current.lock().unwrap();
        if let Some(host) = current.as_ref() {
            host.cancel(status);
        }
        // A graph woken by stream cancellation must see a concurrent native stop.
        if detach {
            current.take();
        }
    }
}
impl Drop for Control {
    fn drop(&mut self) {
        self.cancel(SPORE_CANCELLED, true);
        self.queue.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Clone)]
pub struct SignalProcessor(Arc<Control>);

impl SignalProcessor {
    pub(super) fn new(
        id: &str,
        plugin: Arc<Plugin>,
        params: Vec<(CString, Value)>,
    ) -> Result<Self> {
        let (queue, recv) = mpsc::channel::<Command>();
        let (tx, ready) = mpsc::sync_channel(1);
        let id = id.to_owned();
        let library = plugin.clone();
        let thread = thread::Builder::new()
            .name(format!("dsp-control-{id}"))
            .spawn(move || {
                let mut native = Native {
                    id,
                    plugin: library,
                    params,
                    instance: None,
                    running: None,
                };
                let result = native.instance().map(|_| ());
                if tx.send(result).is_ok() {
                    for cmd in recv {
                        cmd(&mut native);
                    }
                }
            })?;
        let control = Self(Arc::new(Control {
            plugin,
            queue: Some(queue),
            thread: Some(thread),
            transition: Default::default(),
            current: Mutex::default(),
            epoch: Arc::default(),
        }));
        ready.recv()??;
        Ok(control)
    }

    fn submit<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Native) -> Result<T> + Send + 'static,
    ) -> Reply<T> {
        let (tx, rx) = oneshot::channel();
        let _ = self.0.queue.as_ref().unwrap().send(Box::new(move |n| {
            let _ = tx.send(f(n));
        }));
        rx
    }
    pub fn descriptor(&self) -> &Descriptor {
        &self.0.plugin.descriptor
    }
    pub fn start(&mut self, ports: BTreeMap<String, PortBinding>) -> Result<()> {
        futures_lite::future::block_on(self.begin(ports))
    }
    pub(crate) async fn begin(&mut self, ports: BTreeMap<String, PortBinding>) -> Result<()> {
        let _transition = self.0.transition.lock().await;
        let host = receive(self.submit(move |n| {
            n.start(ports)?;
            Ok(n.running.as_ref().unwrap().host.clone())
        }))
        .await?;
        *self.0.current.lock().unwrap() = Some(host);
        Ok(())
    }
    pub(crate) fn completion(
        &self,
    ) -> tokio::sync::watch::Receiver<Option<Result<(), std::sync::Arc<crate::Error>>>> {
        match self.0.current.lock().unwrap().as_ref() {
            Some(host) => host.done.subscribe(),
            // A native handle can stop the processor before the graph handles the disconnect.
            None => {
                tokio::sync::watch::channel(Some(Err(std::sync::Arc::new(crate::Error::Stopped)))).1
            }
        }
    }
    pub fn stop(&mut self) -> Result<()> {
        futures_lite::future::block_on(self.halt())
    }
    pub(crate) fn interrupt(&self, status: SporeStatus) {
        self.0.cancel(status, false);
    }
    pub(crate) async fn halt(&mut self) -> Result<()> {
        let _transition = self.0.transition.lock().await;
        self.0.cancel(SPORE_CANCELLED, true);
        receive(self.submit(Native::stop)).await
    }
    /// Submit synchronously to preserve JS call order before either future is polled.
    pub fn read(&self, name: String) -> impl Future<Output = Result<Value>> + use<> {
        receive(self.submit(move |n| n.get(&name)))
    }
    pub fn write(&self, name: String, value: Value) -> impl Future<Output = Result<()>> + use<> {
        let epoch = self.0.epoch.clone();
        let submitted = epoch.load(Ordering::SeqCst);
        receive(self.submit(move |n| {
            if epoch.load(Ordering::SeqCst) != submitted {
                return Err(crate::Error::SetCancelled);
            }
            n.set(&name, &value)
        }))
    }
    pub fn get(&mut self, name: &str) -> Result<Value> {
        futures_lite::future::block_on(self.read(name.into()))
    }
    pub fn set(&mut self, name: &str, value: &Value) -> Result<()> {
        futures_lite::future::block_on(self.write(name.into(), value.clone()))
    }
}
