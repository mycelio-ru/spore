//! Nonblocking PCM devices. Drop interrupts playback and releases the device.
mod alsa;
mod device;
pub mod errors;
mod format;
mod input;
mod output;

pub use device::Device;
pub use format::{PcmFormat, PcmMode};
pub use input::{AudioInput, Capture};
pub use output::AudioOutput;

pub use errors::{Error, Result};
