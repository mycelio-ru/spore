//! Control-only example for exercising the ABI without hardware.
use signal_processor_abi::*;
use std::ffi::{CStr, c_char, c_void};
use std::ptr;

const fn property(name: &'static CStr, type_: u32, flags: u32) -> SporeProperty {
    SporeProperty {
        name: name.as_ptr(),
        type_,
        flags,
        unit: ptr::null(),
        description: ptr::null(),
        minimum: ptr::null(),
        maximum: ptr::null(),
        default_value: ptr::null(),
        allowed: ptr::null(),
        allowed_count: 0,
    }
}

const PARAMS: &[SporeProperty] = &[property(c"gain", SPORE_I64, 0)];
const VARIABLES: &[SporeProperty] = &[
    property(c"initial", SPORE_I64, SPORE_READ_ONLY),
    property(c"gain", SPORE_F64, SPORE_READ_WRITE),
];
const DESCRIPTOR: &SporeDescriptor = &SporeDescriptor {
    struct_size: size_of::<SporeDescriptor>() as u32,
    inputs: ptr::null(),
    input_count: 0,
    outputs: ptr::null(),
    output_count: 0,
    params: PARAMS.as_ptr(),
    param_count: PARAMS.len() as u32,
    variables: VARIABLES.as_ptr(),
    variable_count: VARIABLES.len() as u32,
};

struct State {
    initial: i64,
    gain: f64,
}

unsafe fn invalid(diag: *mut c_char, cap: usize, reason: &CStr) -> SporeStatus {
    if cap != 0 {
        let n = reason.to_bytes().len().min(cap - 1);
        unsafe {
            ptr::copy_nonoverlapping(reason.as_ptr(), diag, n);
            diag.add(n).write(0);
        }
    }
    SPORE_INVALID_CONFIG
}

unsafe extern "C" fn create(
    params: *const SporeParam,
    count: u32,
    out: *mut *mut c_void,
    diag: *mut c_char,
    cap: usize,
) -> SporeStatus {
    unsafe {
        out.write(ptr::null_mut());
        let initial = match count {
            0 if params.is_null() => 0,
            1 if !params.is_null()
                && CStr::from_ptr((*params).name) == c"gain"
                && (*params).value.type_ == SPORE_I64 =>
            {
                (*params).value.data.integer
            }
            _ => return invalid(diag, cap, c"expected optional integer gain"),
        };
        out.write(Box::into_raw(Box::new(State { initial, gain: 1.0 })).cast());
    }
    SPORE_OK
}

unsafe extern "C" fn destroy(instance: *mut c_void) {
    drop(unsafe { Box::from_raw(instance.cast::<State>()) });
}
unsafe extern "C" fn start(
    _: *mut c_void,
    _: *const SporeHostApi,
    _: *const SporeBinding,
    _: u32,
    _: *mut c_char,
    _: usize,
) -> SporeStatus {
    SPORE_OK
}
unsafe extern "C" fn stop(_: *mut c_void) {}

unsafe extern "C" fn get(
    instance: *mut c_void,
    name: *const c_char,
    out: *mut SporeValue,
    diag: *mut c_char,
    cap: usize,
) -> SporeStatus {
    unsafe {
        let state = &*instance.cast::<State>();
        let value = match CStr::from_ptr(name).to_bytes() {
            b"gain" => SporeValue {
                type_: SPORE_F64,
                data: SporeScalar { real: state.gain },
            },
            b"initial" => SporeValue {
                type_: SPORE_I64,
                data: SporeScalar {
                    integer: state.initial,
                },
            },
            _ => return invalid(diag, cap, c"unknown variable"),
        };
        out.write(value);
    }
    SPORE_OK
}
unsafe extern "C" fn set(
    instance: *mut c_void,
    name: *const c_char,
    value: *const SporeValue,
    diag: *mut c_char,
    cap: usize,
) -> SporeStatus {
    unsafe {
        if CStr::from_ptr(name) != c"gain"
            || (*value).type_ != SPORE_F64
            || !(*value).data.real.is_finite()
        {
            return invalid(diag, cap, c"expected finite gain");
        }
        (*instance.cast::<State>()).gain = (*value).data.real;
    }
    SPORE_OK
}

struct StaticApi(SporeDspApi);
// SAFETY: all pointers in this table reference immutable static data or functions.
unsafe impl Sync for StaticApi {}
static API: StaticApi = StaticApi(SporeDspApi {
    abi_version: SPORE_DSP_ABI_VERSION,
    struct_size: size_of::<SporeDspApi>() as u32,
    descriptor: DESCRIPTOR,
    create: Some(create),
    destroy: Some(destroy),
    start: Some(start),
    stop: Some(stop),
    get: Some(get),
    set: Some(set),
});

#[unsafe(no_mangle)]
pub extern "C" fn init() -> *const SporeDspApi {
    &API.0
}
