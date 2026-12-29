//! FFmpeg-backed media capture and recording.
pub mod errors;
pub mod grabber;
mod process;
pub mod recorder;
pub use grabber::Grabber;
pub use process::Interrupt;
use process::ffmpeg;
pub use recorder::Recorder;

pub use errors::{Error, Result};
