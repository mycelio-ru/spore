//! Optional SDK for Spore C ABI v1. Each configured instance owns its plugin state.
mod adapter;
mod ports;
pub use ports::{Input, Interest, Output, PortResult, Ports, ReadBlock, WriteBlock};
pub use signal_processor_abi as sys;
use std::{
    ffi::{CStr, CString},
    ptr,
};
use sys::*;

#[repr(transparent)]
pub struct SamplePort(SporePort);
// Constructors accept only immutable static descriptor data.
unsafe impl Sync for SamplePort {}
impl SamplePort {
    pub const fn new(
        name: &'static CStr,
        kind: u32,
        required: bool,
        modes: &'static [SporeMode],
    ) -> Self {
        assert!(modes.len() <= u32::MAX as usize);
        Self(SporePort {
            name: name.as_ptr(),
            kind,
            required: required as u32,
            modes: modes.as_ptr(),
            mode_count: modes.len() as u32,
        })
    }
}

#[repr(transparent)]
pub struct Property(SporeProperty);
unsafe impl Sync for Property {}
impl Property {
    pub const fn new(name: &'static CStr, value_type: u32, flags: u32) -> Self {
        Self(SporeProperty {
            name: name.as_ptr(),
            type_: value_type,
            flags,
            unit: ptr::null(),
            description: ptr::null(),
            minimum: ptr::null(),
            maximum: ptr::null(),
            default_value: ptr::null(),
            allowed: ptr::null(),
            allowed_count: 0,
        })
    }
    pub const fn with_unit(mut self, unit: &'static CStr) -> Self {
        self.0.unit = unit.as_ptr();
        self
    }
}

#[derive(Clone, Debug)]
pub enum Value {
    Bool(bool),
    Integer(i64),
    Real(f64),
    String(CString),
}

pub trait Plugin: Sized + Send + Sync + 'static {
    const INPUTS: &'static [SamplePort] = &[];
    const OUTPUTS: &'static [SamplePort] = &[];
    const PARAMS: &'static [Property] = &[];
    const VARIABLES: &'static [Property] = &[];

    fn create(params: &[(&CStr, Value)]) -> Result<Self, String>;
    fn run(&self, ports: Ports<'_>) -> PortResult<()>;
    fn get(&self, _: &CStr) -> Result<Value, String> {
        Err("unknown variable".into())
    }
    fn set(&self, _: &CStr, _: Value) -> Result<(), String> {
        Err("unknown variable".into())
    }
}

#[doc(hidden)]
pub use adapter::api;

/// Exports the public C entry point for one plugin type in a cdylib.
#[macro_export]
macro_rules! export {
    ($plugin:ty) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn init() -> *const $crate::sys::SporeDspApi {
            $crate::api::<$plugin>()
        }
    };
}
