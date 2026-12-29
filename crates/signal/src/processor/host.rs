use super::{
    Descriptor,
    stream::{Input, Stream},
};
use crate::Result;
use crate::stream::{StreamBlock, WriteBlock};
use futures_util::{StreamExt, stream::FuturesUnordered};
use signal_processor_abi::*;
use std::{
    collections::{BTreeMap, HashMap},
    ffi::{CStr, CString, c_char, c_void},
    mem::size_of,
    ptr,
    rc::Rc,
    slice,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

pub enum PortBinding {
    Input(Arc<Stream>),
    Output(Arc<Stream>),
}

enum Port {
    Input(Input),
    Output(Arc<Stream>),
}

impl Port {
    fn stream(&self) -> &Stream {
        match self {
            Self::Input(input) => &input.stream,
            Self::Output(stream) => stream,
        }
    }

    fn valid_events(&self, events: u32) -> bool {
        match self {
            Self::Input(_) => events == SPORE_WAIT_READ,
            Self::Output(_) => events != 0 && events & !(SPORE_WAIT_WRITE | SPORE_WAIT_BUFFER) == 0,
        }
    }

    async fn wait(&self, events: u32, mut stop: watch::Receiver<bool>) {
        let stream = self.stream();
        let mut state = stream.state.subscribe();
        tokio::select! {
            biased;
            _ = state.wait_for(|s| *s != SPORE_OK) => {}
            _ = async {
                match self {
                    Self::Input(input) => input.wait(&mut stop).await,
                    Self::Output(_) => tokio::select! {
                        _ = stream.pool.wait_available(), if events & SPORE_WAIT_BUFFER != 0 => {},
                        _ = stream.channel.wait_writable(&mut stop), if events & SPORE_WAIT_WRITE != 0 => {},
                    }
                }
            } => {}
        }
    }
}

enum Lease {
    Read { _block: Arc<StreamBlock> },
    Write(usize, WriteBlock),
}

#[derive(Default)]
struct Leases {
    last: usize,
    entries: HashMap<usize, Lease>,
}

impl Leases {
    fn insert(&mut self, lease: Lease) -> Result<*mut c_void, SporeStatus> {
        self.last = self.last.checked_add(1).ok_or(SPORE_INTERNAL_ERROR)?;
        self.entries.insert(self.last, lease);
        Ok(ptr::without_provenance_mut(self.last))
    }
}

pub(crate) struct Host {
    pub(crate) done: watch::Sender<Option<Result<(), std::sync::Arc<crate::Error>>>>,
    ports: Vec<Port>,
    leases: Mutex<Leases>,
    stop: watch::Sender<bool>,
    failure: Mutex<Option<String>>,
}

impl Host {
    fn port(&self, handle: *mut c_void) -> Option<&Port> {
        self.ports.get(handle.addr().checked_sub(1)?)
    }

    fn status(&self) -> SporeStatus {
        if *self.stop.borrow() {
            self.stop_status()
        } else {
            SPORE_OK
        }
    }

    fn stop_status(&self) -> SporeStatus {
        if self.failure.lock().unwrap().is_some() {
            SPORE_INTERNAL_ERROR
        } else {
            SPORE_CANCELLED
        }
    }

    pub(crate) fn cancel(&self, status: SporeStatus) {
        self.stop.send_replace(true);
        for port in &self.ports {
            if let Port::Output(stream) = port {
                stream.end(status);
            }
        }
    }
}

// The ABI guarantees context is live through stop. Handles are indices, never foreign allocations.
unsafe extern "C" fn read(
    ctx: *mut c_void,
    port: *mut c_void,
    out: *mut SporeReadBlock,
) -> SporeStatus {
    let host = unsafe { &*ctx.cast::<Host>() };
    let Some(Port::Input(input)) = host.port(port) else {
        return SPORE_INVALID_CONFIG;
    };
    if out.is_null() || !out.is_aligned() {
        return SPORE_INVALID_CONFIG;
    }
    let status = host.status();
    if status != SPORE_OK {
        return status;
    }
    let block = match input.read() {
        Ok(block) => block,
        Err(status) => return status,
    };
    let data = block.bytes().as_ptr().cast();
    let info = block.info();
    let token = match host
        .leases
        .lock()
        .unwrap()
        .insert(Lease::Read { _block: block })
    {
        Ok(t) => t,
        Err(s) => return s,
    };
    unsafe {
        out.write(SporeReadBlock { token, data, info });
    }
    SPORE_OK
}

unsafe extern "C" fn acquire(
    ctx: *mut c_void,
    port: *mut c_void,
    min_frames: u64,
    out: *mut SporeWriteBlock,
) -> SporeStatus {
    let host = unsafe { &*ctx.cast::<Host>() };
    let Some(Port::Output(stream)) = host.port(port) else {
        return SPORE_INVALID_CONFIG;
    };
    let capacity_frames = stream.pool.capacity_frames() as u64;
    if out.is_null() || !out.is_aligned() || min_frames > capacity_frames {
        return SPORE_INVALID_CONFIG;
    }
    let status = host.status();
    if status != SPORE_OK {
        return status;
    }
    let state = *stream.state.borrow();
    if state != SPORE_OK {
        return state;
    }
    let Some(mut block) = stream.pool.acquire() else {
        return SPORE_WOULD_BLOCK;
    };
    let data = block.bytes_mut().as_mut_ptr().cast();
    let token = match host
        .leases
        .lock()
        .unwrap()
        .insert(Lease::Write(port.addr(), block))
    {
        Ok(t) => t,
        Err(s) => return s,
    };
    unsafe {
        out.write(SporeWriteBlock {
            token,
            data,
            capacity_frames,
        });
    }
    SPORE_OK
}

unsafe extern "C" fn publish(
    ctx: *mut c_void,
    port: *mut c_void,
    token: *mut c_void,
    info: *const SporeBlockInfo,
) -> SporeStatus {
    let host = unsafe { &*ctx.cast::<Host>() };
    let Some(Port::Output(stream)) = host.port(port) else {
        return SPORE_INVALID_CONFIG;
    };
    if info.is_null() || !info.is_aligned() {
        return SPORE_INVALID_CONFIG;
    }
    let status = host.status();
    if status != SPORE_OK {
        return status;
    }
    let mut leases = host.leases.lock().unwrap();
    let key = token.addr();
    if !matches!(leases.entries.get(&key), Some(Lease::Write(p, _)) if *p == port.addr()) {
        return SPORE_INVALID_CONFIG;
    }
    let Some(Lease::Write(id, block)) = leases.entries.remove(&key) else {
        unreachable!()
    };
    let (block, status) = match stream.finish(block, unsafe { *info }) {
        Err(err) => err,
        Ok(block) => {
            let block = Arc::new(block);
            let status = stream.try_publish(&block);
            if status == SPORE_OK {
                return status;
            }
            // Failed delivery returned its only queued reference. The writer still owns this allocation.
            (
                Arc::try_unwrap(block)
                    .unwrap()
                    .into_write()
                    .expect("unpublished buffer"),
                status,
            )
        }
    };
    leases.entries.insert(key, Lease::Write(id, block));
    status
}

unsafe extern "C" fn release(ctx: *mut c_void, token: *mut c_void) {
    let host = unsafe { &*ctx.cast::<Host>() };
    host.leases.lock().unwrap().entries.remove(&token.addr());
}

unsafe extern "C" fn wait(
    ctx: *mut c_void,
    interests: *const SporeInterest,
    count: u32,
    ready: *mut u32,
) -> SporeStatus {
    let host = unsafe { &*ctx.cast::<Host>() };
    if count == 0
        || count as usize > isize::MAX as usize / size_of::<SporeInterest>()
        || interests.is_null()
        || !interests.is_aligned()
        || ready.is_null()
        || !ready.is_aligned()
    {
        return SPORE_INVALID_CONFIG;
    }
    let mut waits = FuturesUnordered::new();
    for (index, interest) in unsafe { slice::from_raw_parts(interests, count as usize) }
        .iter()
        .enumerate()
    {
        let Some(port) = host.port(interest.port) else {
            return SPORE_INVALID_CONFIG;
        };
        let events = interest.events;
        if !port.valid_events(events) {
            return SPORE_INVALID_CONFIG;
        }
        let stop = host.stop.subscribe();
        waits.push(async move {
            port.wait(events, stop).await;
            index as u32
        });
    }
    let mut stop = host.stop.subscribe();
    futures_lite::future::block_on(async {
        tokio::select! {
            biased;
            _ = stop.wait_for(|s| *s) => host.stop_status(),
            Some(index) = waits.next() => {
                let status = host.status();
                if status == SPORE_OK { unsafe { ready.write(index); } }
                status
            }
        }
    })
}

unsafe extern "C" fn close_output(ctx: *mut c_void, port: *mut c_void) -> SporeStatus {
    let host = unsafe { &*ctx.cast::<Host>() };
    let Some(Port::Output(stream)) = host.port(port) else {
        return SPORE_INVALID_CONFIG;
    };
    let status = host.status();
    if status != SPORE_OK {
        return status;
    }
    stream.close();
    if host.ports.iter().all(|p| match p {
        Port::Input(_) => true,
        Port::Output(s) => *s.state.borrow() == SPORE_EOF,
    }) {
        host.done.send_replace(Some(Ok(())));
    }
    SPORE_OK
}

unsafe extern "C" fn complete(ctx: *mut c_void) {
    let host = unsafe { &*ctx.cast::<Host>() };
    if host.status() != SPORE_OK {
        return;
    }
    for p in &host.ports {
        if let Port::Output(s) = p {
            s.close();
        }
    }
    host.done.send_if_modified(|r| {
        if r.is_some() {
            false
        } else {
            *r = Some(Ok(()));
            true
        }
    });
}

unsafe extern "C" fn fail(ctx: *mut c_void, diagnostic: *const c_char) {
    let host = unsafe { &*ctx.cast::<Host>() };
    let detail = if diagnostic.is_null() {
        "DSP worker failed".into()
    } else {
        unsafe { CStr::from_ptr(diagnostic) }
            .to_string_lossy()
            .into_owned()
    };
    let detail = host.failure.lock().unwrap().get_or_insert(detail).clone();
    host.done
        .send_replace(Some(Err(Arc::new(crate::Error::Diagnostic(detail)))));
    host.cancel(SPORE_INTERNAL_ERROR);
}

pub(super) struct Running {
    pub(super) host: Arc<Host>,
    pub api: SporeHostApi,
    pub bindings: Vec<SporeBinding>,
    _names: Vec<CString>,
}

impl Running {
    pub fn new(
        descriptor: &Descriptor,
        mut given: BTreeMap<String, PortBinding>,
    ) -> Result<Rc<Self>> {
        let mut ports = Vec::new();
        let mut names = Vec::new();
        let mut bindings = Vec::new();
        for (dir, specs) in [
            (SPORE_INPUT, &descriptor.inputs),
            (SPORE_OUTPUT, &descriptor.outputs),
        ] {
            for (name, spec) in specs {
                let Some(binding) = given.remove(name) else {
                    if spec.required {
                        return Err(crate::Error::RequiredPort(format!(
                            "missing required port '{name}'"
                        )));
                    }
                    continue;
                };
                let port = match (dir, binding) {
                    (SPORE_INPUT, PortBinding::Input(stream)) => Port::Input(Input::new(stream)),
                    (SPORE_OUTPUT, PortBinding::Output(stream)) => Port::Output(stream),
                    _ => {
                        return Err(crate::Error::Direction(format!(
                            "wrong direction for port '{name}'"
                        )));
                    }
                };
                let mode = port.stream().pool.mode();
                if !(mode.kind() == Some(spec.kind) && spec.modes.iter().any(|m| m.accepts(&mode)))
                {
                    return Err(crate::Error::PortMode(format!(
                        "incompatible sample mode for port '{name}'"
                    )));
                };
                let s = CString::new(name.as_str())?;
                bindings.push(SporeBinding {
                    name: s.as_ptr(),
                    direction: dir,
                    port: ptr::without_provenance_mut(ports.len() + 1),
                    mode,
                });
                names.push(s);
                ports.push(port);
            }
        }
        if !given.is_empty() {
            return Err(crate::Error::UnknownPorts(format!(
                "unknown ports {:?}",
                given.keys()
            )));
        }
        let host = Arc::new(Host {
            ports,
            leases: Mutex::default(),
            stop: watch::Sender::new(false),
            failure: Mutex::default(),
            done: watch::Sender::new(None),
        });
        let api = SporeHostApi {
            abi_version: SPORE_DSP_ABI_VERSION,
            struct_size: size_of::<SporeHostApi>() as u32,
            context: Arc::as_ptr(&host).cast_mut().cast(),
            read: Some(read),
            acquire: Some(acquire),
            publish: Some(publish),
            release: Some(release),
            wait: Some(wait),
            close_output: Some(close_output),
            fail: Some(fail),
            complete: Some(complete),
        };
        Ok(Rc::new(Self {
            host,
            api,
            bindings,
            _names: names,
        }))
    }

    pub fn cancel(&self) {
        self.host.cancel(SPORE_CANCELLED);
    }
    pub fn failure(&self) -> Option<String> {
        self.host.failure.lock().unwrap().clone()
    }
}
