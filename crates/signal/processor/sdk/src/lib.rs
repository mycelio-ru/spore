//! Optional SDK for Spore C ABI v1. Each configured instance owns its plugin state.
mod errors;
pub use errors::Error;
mod adapter;
mod plugin;
mod ports;

#[doc(hidden)]
pub use adapter::api;
pub use plugin::{Plugin, Property, SamplePort, Value};
pub use ports::{Input, Interest, Output, PortResult, Ports, ReadBlock, WriteBlock};
pub use signal_processor_abi as sys;
