use crate::{PcmMode, alsa::Pcm};
use anyhow::Result;

pub struct AudioOutput(pub(super) Pcm);

impl AudioOutput {
    pub fn open(device: &crate::Device, mode: PcmMode) -> Result<Self> {
        Pcm::output(device, mode).map(Self)
    }

    /// Return the number of frames consumed. Check cancellation before retrying a short write.
    pub fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        self.0.write(bytes)
    }

    /// False while frames remain queued. Drop the device to interrupt playback.
    pub fn drain(&mut self) -> Result<bool> {
        self.0.drain()
    }
}
