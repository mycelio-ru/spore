use crate::Error;
use crate::{Plugin, Ports, Value, ports::WorkerHost, sys::*};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    mem::size_of,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr, slice,
    sync::Arc,
    thread::{self, JoinHandle},
};

struct Instance<P> {
    plugin: Arc<P>,
    worker: Option<JoinHandle<()>>,
    last: Option<Value>,
}

impl<P: Plugin> Instance<P> {
    const DESCRIPTOR: SporeDescriptor = {
        assert!(
            P::INPUTS.len() <= u32::MAX as usize
                && P::OUTPUTS.len() <= u32::MAX as usize
                && P::PARAMS.len() <= u32::MAX as usize
                && P::VARIABLES.len() <= u32::MAX as usize
        );
        SporeDescriptor {
            struct_size: size_of::<SporeDescriptor>() as u32,
            inputs: P::INPUTS.as_ptr().cast(),
            input_count: P::INPUTS.len() as u32,
            outputs: P::OUTPUTS.as_ptr().cast(),
            output_count: P::OUTPUTS.len() as u32,
            params: P::PARAMS.as_ptr().cast(),
            param_count: P::PARAMS.len() as u32,
            variables: P::VARIABLES.as_ptr().cast(),
            variable_count: P::VARIABLES.len() as u32,
        }
    };
    const API: SporeDspApi = SporeDspApi {
        abi_version: SPORE_DSP_ABI_VERSION,
        struct_size: size_of::<SporeDspApi>() as u32,
        descriptor: &Self::DESCRIPTOR,
        create: Some(create::<P>),
        destroy: Some(destroy::<P>),
        start: Some(start::<P>),
        stop: Some(stop::<P>),
        get: Some(get::<P>),
        set: Some(set::<P>),
    };
}

pub fn api<P: Plugin>() -> &'static SporeDspApi {
    &Instance::<P>::API
}

fn control(diag: *mut c_char, cap: usize, f: impl FnOnce() -> Result<(), Error>) -> SporeStatus {
    let (status, msg) = match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => return SPORE_OK,
        Ok(Err(message)) => (SPORE_INVALID_CONFIG, message.to_string()),
        Err(_) => (SPORE_INTERNAL_ERROR, "DSP plugin panicked".into()),
    };
    if cap != 0 && !diag.is_null() {
        let n = msg.len().min(cap - 1);
        unsafe {
            ptr::copy_nonoverlapping(msg.as_ptr().cast(), diag, n);
            diag.add(n).write(0);
        }
    }
    status
}

unsafe fn value(raw: &SporeValue) -> Result<Value, Error> {
    Ok(unsafe {
        match raw.type_ {
            SPORE_BOOL if raw.data.boolean <= 1 => Value::Bool(raw.data.boolean != 0),
            SPORE_I64 => Value::Integer(raw.data.integer),
            SPORE_F64 if raw.data.real.is_finite() => Value::Real(raw.data.real),
            SPORE_STRING if !raw.data.string.is_null() => {
                Value::String(CStr::from_ptr(raw.data.string).into())
            }
            _ => return Err(Error::Invalid("invalid DSP scalar".into())),
        }
    })
}

fn raw(value: &Value) -> SporeValue {
    let (type_, data) = match value {
        Value::Bool(b) => (SPORE_BOOL, SporeScalar { boolean: *b as u8 }),
        Value::Integer(n) => (SPORE_I64, SporeScalar { integer: *n }),
        Value::Real(x) => (SPORE_F64, SporeScalar { real: *x }),
        Value::String(s) => (SPORE_STRING, SporeScalar { string: s.as_ptr() }),
    };
    SporeValue { type_, data }
}

// The C ABI supplies live input arrays, output buffers, and a valid instance for serialized control calls.
unsafe extern "C" fn create<P: Plugin>(
    params: *const SporeParam,
    count: u32,
    out: *mut *mut c_void,
    diag: *mut c_char,
    cap: usize,
) -> SporeStatus {
    control(diag, cap, || {
        let params = if count == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(params, count as usize) }
        };
        let params = params
            .iter()
            .map(|p| unsafe { Ok((CStr::from_ptr(p.name), value(&p.value)?)) })
            .collect::<Result<Vec<_>, Error>>()?;
        let instance = Box::new(Instance {
            plugin: Arc::new(P::create(&params)?),
            worker: None,
            last: None,
        });
        unsafe {
            out.write(Box::into_raw(instance).cast());
        }
        Ok(())
    })
}

unsafe extern "C" fn get<P: Plugin>(
    instance: *mut c_void,
    name: *const c_char,
    out: *mut SporeValue,
    diag: *mut c_char,
    cap: usize,
) -> SporeStatus {
    control(diag, cap, || {
        let instance = unsafe { &mut *instance.cast::<Instance<P>>() };
        let v = instance.plugin.get(unsafe { CStr::from_ptr(name) })?;
        unsafe {
            out.write(raw(instance.last.insert(v)));
        }
        Ok(())
    })
}

unsafe extern "C" fn set<P: Plugin>(
    instance: *mut c_void,
    name: *const c_char,
    input: *const SporeValue,
    diag: *mut c_char,
    cap: usize,
) -> SporeStatus {
    control(diag, cap, || unsafe {
        (*instance.cast::<Instance<P>>())
            .plugin
            .set(CStr::from_ptr(name), value(&*input)?)
    })
}

impl WorkerHost {
    fn run<P: Plugin>(self, plugin: Arc<P>) {
        let result = catch_unwind(AssertUnwindSafe(|| plugin.run(Ports(&self))));
        let diagnostic = match result {
            Ok(Ok(())) => {
                if let Some(complete) = self.api.complete {
                    unsafe { complete(self.api.context) }
                }
                return;
            }
            Ok(Err(SPORE_CANCELLED)) => return,
            Ok(Err(status)) => format!("DSP worker status {status}"),
            Err(_) => "DSP worker panicked".into(),
        };
        let h = &self.api;
        let msg = CString::new(diagnostic).expect("internal diagnostic");
        unsafe {
            h.fail.unwrap()(h.context, msg.as_ptr());
        }
    }
}

unsafe extern "C" fn start<P: Plugin>(
    instance: *mut c_void,
    host: *const SporeHostApi,
    b: *const SporeBinding,
    n: u32,
    diag: *mut c_char,
    cap: usize,
) -> SporeStatus {
    control(diag, cap, || {
        let instance = unsafe { &mut *instance.cast::<Instance<P>>() };
        if instance.worker.is_some() {
            return Err(Error::Invalid("worker already running".into()));
        }
        if host.is_null() || !host.cast::<u32>().is_aligned() {
            return Err(Error::Invalid("invalid host API".into()));
        }
        let prefix = host.cast::<u32>();
        let size = unsafe { prefix.add(1).read() } as usize;
        let base = std::mem::offset_of!(SporeHostApi, complete);
        if unsafe { prefix.read() } != SPORE_DSP_ABI_VERSION || size < base || !host.is_aligned() {
            return Err(Error::Invalid("incompatible host API".into()));
        }
        // Old hosts provide exactly the original prefix. Keep trailing callbacks absent.
        let mut h: SporeHostApi = unsafe { std::mem::zeroed() };
        let copied = if size >= size_of::<SporeHostApi>() {
            size_of::<SporeHostApi>()
        } else {
            base
        };
        unsafe {
            ptr::copy_nonoverlapping(host.cast::<u8>(), ptr::from_mut(&mut h).cast(), copied);
        }
        if h.read.is_none()
            || h.acquire.is_none()
            || h.publish.is_none()
            || h.release.is_none()
            || h.wait.is_none()
            || h.close_output.is_none()
            || h.fail.is_none()
        {
            return Err(Error::Invalid("incomplete host API".into()));
        }
        if n != 0
            && (b.is_null()
                || !b.is_aligned()
                || n as usize > isize::MAX as usize / size_of::<SporeBinding>())
        {
            return Err(Error::Invalid("invalid port bindings".into()));
        }
        let host = WorkerHost {
            api: h,
            bindings: b,
            count: n,
        };
        let plugin = instance.plugin.clone();
        instance.worker = Some(thread::Builder::new().spawn(move || host.run(plugin))?);
        Ok(())
    })
}

unsafe extern "C" fn stop<P: Plugin>(instance: *mut c_void) {
    let instance = unsafe { &mut *instance.cast::<Instance<P>>() };
    if let Some(worker) = instance.worker.take() {
        let _ = worker.join();
    }
}

unsafe extern "C" fn destroy<P: Plugin>(instance: *mut c_void) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        drop(unsafe { Box::from_raw(instance.cast::<Instance<P>>()) })
    }));
}
