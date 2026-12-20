use crate::sys::*;
use std::{
    ffi::{CStr, c_void},
    mem::MaybeUninit,
    slice,
};

pub type PortResult<T> = Result<T, SporeStatus>;

fn status(code: SporeStatus) -> PortResult<()> {
    if code == SPORE_OK { Ok(()) } else { Err(code) }
}

// Only created by start. stop joins the worker before any of these addresses expire.
pub(crate) struct WorkerHost {
    pub api: SporeHostApi,
    pub bindings: *const SporeBinding,
    pub count: u32,
}
unsafe impl Send for WorkerHost {}
unsafe impl Sync for WorkerHost {}

#[derive(Clone, Copy)]
pub struct Ports<'a>(pub(crate) &'a WorkerHost);

impl<'a> Ports<'a> {
    fn find(&self, name: &CStr, direction: u32) -> PortResult<Port<'a>> {
        let bindings = if self.0.count == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(self.0.bindings, self.0.count as usize) }
        };
        let binding = bindings
            .iter()
            .find(|b| b.direction == direction && unsafe { CStr::from_ptr(b.name) } == name)
            .ok_or(SPORE_INVALID_CONFIG)?;
        Ok(Port {
            host: *self,
            binding,
        })
    }

    pub fn input(&self, name: &CStr) -> PortResult<Input<'a>> {
        self.find(name, SPORE_INPUT).map(Input)
    }
    pub fn output(&self, name: &CStr) -> PortResult<Output<'a>> {
        self.find(name, SPORE_OUTPUT).map(Output)
    }

    /// Wait for any selected input, output queue, or output pool. Retry its operation after waking.
    pub fn wait(&self, interests: &[Interest<'_>]) -> PortResult<usize> {
        if interests.is_empty() || interests.len() > u32::MAX as usize {
            return Err(SPORE_INVALID_CONFIG);
        }
        let mut raw = Vec::with_capacity(interests.len());
        for interest in interests {
            if !std::ptr::eq(interest.port.host.0, self.0) {
                return Err(SPORE_INVALID_CONFIG);
            }
            raw.push(interest.raw());
        }
        self.wait_raw(&raw)
    }

    fn wait_raw(&self, interests: &[SporeInterest]) -> PortResult<usize> {
        let h = self.api();
        let mut index = 0;
        status(unsafe {
            h.wait.unwrap()(
                h.context,
                interests.as_ptr(),
                interests.len() as u32,
                &mut index,
            )
        })?;
        if index as usize >= interests.len() {
            return Err(SPORE_INTERNAL_ERROR);
        }
        Ok(index as usize)
    }

    /// One output frame per input frame. A filter may instead drive its ports independently.
    pub fn process(
        &self,
        input: &CStr,
        output: &CStr,
        mut filter: impl FnMut(&ReadBlock<'_>, &mut WriteBlock<'_>) -> PortResult<()>,
    ) -> PortResult<()> {
        let input = self.input(input)?;
        let output = self.output(output)?;
        loop {
            let Some(block) = input.read_wait()? else {
                return output.close();
            };
            let mut info = block.info();
            let mut write = output.acquire_wait(info.frames)?;
            filter(&block, &mut write)?;
            drop(block);
            info.mode = output.mode();
            // The output binding supplies its own center, including after a frequency shift.
            info.flags &= !SPORE_HAS_CENTER_HZ;
            write.publish_wait(info)?;
        }
    }

    fn api(&self) -> &'a SporeHostApi {
        &self.0.api
    }
}

#[derive(Clone, Copy)]
struct Port<'a> {
    host: Ports<'a>,
    binding: &'a SporeBinding,
}
// Bindings are immutable through stop, and host functions accept concurrent workers.
unsafe impl Send for Port<'_> {}
unsafe impl Sync for Port<'_> {}

#[derive(Clone, Copy)]
pub struct Interest<'a> {
    port: Port<'a>,
    events: u32,
}

impl Interest<'_> {
    fn raw(&self) -> SporeInterest {
        SporeInterest {
            port: self.port.binding.port,
            events: self.events,
        }
    }
    fn wait(&self) -> PortResult<()> {
        self.port.host.wait_raw(&[self.raw()]).map(|_| ())
    }
}

impl Port<'_> {
    fn byte_len(&self, frames: u64) -> PortResult<usize> {
        let width = self
            .binding
            .mode
            .frame_bytes()
            .ok_or(SPORE_INCOMPATIBLE_FORMAT)?;
        usize::try_from(frames)
            .ok()
            .and_then(|f| f.checked_mul(width))
            .filter(|&n| n <= isize::MAX as usize)
            .ok_or(SPORE_INVALID_CONFIG)
    }
}

#[derive(Clone, Copy)]
pub struct Input<'a>(Port<'a>);

impl<'a> Input<'a> {
    pub fn readable(self) -> Interest<'a> {
        Interest {
            port: self.0,
            events: SPORE_WAIT_READ,
        }
    }
    pub fn wait(self) -> PortResult<()> {
        self.readable().wait()
    }
    pub fn mode(self) -> SporeMode {
        self.0.binding.mode
    }
    /// Block the worker until one block arrives, EOF is reached, or the host interrupts the port.
    pub fn read_wait(self) -> PortResult<Option<ReadBlock<'a>>> {
        loop {
            match self.read() {
                Ok(block) => return Ok(Some(block)),
                Err(SPORE_EOF) => return Ok(None),
                Err(SPORE_WOULD_BLOCK) => self.wait()?,
                Err(status) => return Err(status),
            }
        }
    }
    pub fn read(self) -> PortResult<ReadBlock<'a>> {
        let h = self.0.host.api();
        let mut raw = MaybeUninit::uninit();
        status(unsafe { h.read.unwrap()(h.context, self.0.binding.port, raw.as_mut_ptr()) })?;
        let raw: SporeReadBlock = unsafe { raw.assume_init() };
        let token = Token {
            host: self.0.host,
            raw: raw.token,
        };
        let len = self.0.byte_len(raw.info.frames)?;
        Ok(ReadBlock {
            _token: token,
            data: raw.data.cast(),
            len,
            info: raw.info,
        })
    }
}

#[derive(Clone, Copy)]
pub struct Output<'a>(Port<'a>);

impl<'a> Output<'a> {
    pub fn mode(self) -> SporeMode {
        self.0.binding.mode
    }
    pub fn buffer_available(self) -> Interest<'a> {
        Interest {
            port: self.0,
            events: SPORE_WAIT_BUFFER,
        }
    }
    pub fn writable(self) -> Interest<'a> {
        Interest {
            port: self.0,
            events: SPORE_WAIT_WRITE,
        }
    }
    pub fn wait_buffer(self) -> PortResult<()> {
        self.buffer_available().wait()
    }
    pub fn wait_writable(self) -> PortResult<()> {
        self.writable().wait()
    }
    pub fn close(self) -> PortResult<()> {
        let h = self.0.host.api();
        status(unsafe { h.close_output.unwrap()(h.context, self.0.binding.port) })
    }
    pub fn acquire_wait(self, frames: u64) -> PortResult<WriteBlock<'a>> {
        loop {
            match self.acquire(frames) {
                Err(SPORE_WOULD_BLOCK) => self.wait_buffer()?,
                result => return result,
            }
        }
    }
    pub fn acquire(self, frames: u64) -> PortResult<WriteBlock<'a>> {
        let h = self.0.host.api();
        let mut raw = MaybeUninit::uninit();
        status(unsafe {
            h.acquire.unwrap()(h.context, self.0.binding.port, frames, raw.as_mut_ptr())
        })?;
        let raw: SporeWriteBlock = unsafe { raw.assume_init() };
        let token = Token {
            host: self.0.host,
            raw: raw.token,
        };
        let len = self.0.byte_len(raw.capacity_frames)?;
        Ok(WriteBlock {
            token,
            port: self,
            data: raw.data.cast(),
            len,
        })
    }
}

struct Token<'a> {
    host: Ports<'a>,
    raw: *mut c_void,
}
impl Drop for Token<'_> {
    fn drop(&mut self) {
        let h = self.host.api();
        unsafe { h.release.unwrap()(h.context, self.raw) }
    }
}

pub struct ReadBlock<'a> {
    _token: Token<'a>,
    data: *const u8,
    len: usize,
    info: SporeBlockInfo,
}
// The token pins immutable host memory, including when moved to a scoped background task.
unsafe impl Send for ReadBlock<'_> {}
unsafe impl Sync for ReadBlock<'_> {}
impl ReadBlock<'_> {
    pub fn bytes(&self) -> &[u8] {
        unsafe { slice::from_raw_parts(self.data, self.len) }
    }
    pub fn info(&self) -> SporeBlockInfo {
        self.info
    }
}

pub struct WriteBlock<'a> {
    token: Token<'a>,
    port: Output<'a>,
    data: *mut u8,
    len: usize,
}
// Exclusive ownership moves with the token. Access to samples requires &mut self.
unsafe impl Send for WriteBlock<'_> {}
impl WriteBlock<'_> {
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        unsafe { slice::from_raw_parts_mut(self.data, self.len) }
    }

    /// Retry this exact block under backpressure. Dropping it on cancellation returns it to its pool.
    pub fn publish_wait(mut self, info: SporeBlockInfo) -> PortResult<()> {
        loop {
            match self.publish(info) {
                Ok(()) => return Ok(()),
                Err((block, SPORE_WOULD_BLOCK)) => {
                    self = block;
                    self.port.wait_writable()?;
                }
                Err((_, status)) => return Err(status),
            }
        }
    }

    /// On any error the original token and writable storage are returned for retry or drop.
    pub fn publish(self, info: SporeBlockInfo) -> Result<(), (Self, SporeStatus)> {
        let h = self.token.host.api();
        let code = unsafe {
            h.publish.unwrap()(h.context, self.port.0.binding.port, self.token.raw, &info)
        };
        if code != SPORE_OK {
            return Err((self, code));
        }
        std::mem::forget(self); // publish consumed the token; no release is due.
        Ok(())
    }
}
