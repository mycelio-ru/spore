use crate::{PcmMode, alsa::Pcm};
use anyhow::Result;

pub struct AudioInput {
    pub(super) pcm: Pcm,
    period_frames: usize,
    gap: bool,
}

#[derive(Debug, PartialEq)]
pub struct Capture {
    pub frames: usize,
    pub discontinuity: bool,
}

impl AudioInput {
    pub fn open(device: &crate::Device, mode: PcmMode) -> Result<Self> {
        let pcm = Pcm::input(device, mode)?;
        let period_frames = pcm.period_frames()?;
        Ok(Self {
            pcm,
            period_frames,
            gap: false,
        })
    }

    pub fn period_frames(&self) -> usize {
        self.period_frames
    }

    pub fn start(&mut self) -> Result<()> {
        self.pcm.start()
    }

    /// Read directly into the caller's buffer. None means retry after checking cancellation.
    /// Only the first successful read following recovery reports the gap.
    pub fn read(&mut self, bytes: &mut [u8]) -> Result<Option<Capture>> {
        let frames = self.pcm.read(bytes, &mut self.gap)?;
        Ok((frames != 0).then(|| Capture {
            frames,
            discontinuity: std::mem::take(&mut self.gap),
        }))
    }
}
