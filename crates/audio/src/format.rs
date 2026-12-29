use crate::{Error, Result};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PcmFormat {
    F32,
    S16,
}

/// Interleaved frames, host byte order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PcmMode {
    pub format: PcmFormat,
    pub channels: u32,
    pub sample_rate_hz: u32,
}

impl PcmMode {
    pub fn frame_bytes(self) -> Result<usize> {
        if !(self.sample_rate_hz > 0 && self.channels > 0) {
            return Err(Error::InvalidMode);
        }
        let width = match self.format {
            PcmFormat::F32 => 4,
            PcmFormat::S16 => 2,
        };
        (self.channels as usize)
            .checked_mul(width)
            .ok_or(Error::FrameTooLarge)
    }
}
