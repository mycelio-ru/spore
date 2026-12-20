//! Finite sample storage shared by native workers, channel messages and JS handles.
use signal_processor_abi::*;
use std::{
    fmt, slice,
    sync::{Arc, Mutex},
};
use tokio::sync::{Notify, watch};

pub struct BlockPool {
    mode: SporeMode,
    frames: usize,
    frame_bytes: usize,
    // None after the last graph releases this pool. Readers may still hold published blocks.
    free: Mutex<Option<Vec<Vec<u32>>>>,
    returned: Notify,
    wait_count: Option<watch::Sender<usize>>,
}

impl BlockPool {
    pub fn new(mode: SporeMode, frames: usize, count: usize) -> Result<Arc<Self>, &'static str> {
        Self::with_wait_count(mode, frames, count, None)
    }

    pub fn with_wait_count(
        mode: SporeMode,
        frames: usize,
        count: usize,
        wait_count: Option<watch::Sender<usize>>,
    ) -> Result<Arc<Self>, &'static str> {
        let frame_bytes = mode
            .frame_bytes()
            .ok_or("unsupported frame layout or format")?;
        if !mode.sample_rate_hz.is_finite()
            || mode.sample_rate_hz <= 0.0
            || !(mode.scale == SPORE_SCALE_ANY
                || (mode.scale == SPORE_SCALE_EXACT
                    && mode.zero_code.is_finite()
                    && mode.full_scale.is_finite()
                    && mode.full_scale > 0.0))
        {
            return Err("invalid actual sample mode");
        }
        if frames == 0 || count == 0 {
            return Err("empty block pool");
        }
        let words = frames
            .checked_mul(frame_bytes)
            .ok_or("block too large")?
            .div_ceil(4);
        let mut free = Vec::new();
        free.try_reserve_exact(count)
            .map_err(|_| "pool too large")?;
        for _ in 0..count {
            let mut buffer = Vec::new();
            buffer
                .try_reserve_exact(words)
                .map_err(|_| "block too large")?;
            buffer.resize(words, 0);
            free.push(buffer);
        }
        Ok(Arc::new(Self {
            mode,
            frames,
            frame_bytes,
            free: Mutex::new(Some(free)),
            returned: Notify::new(),
            wait_count,
        }))
    }

    pub fn mode(&self) -> SporeMode {
        self.mode
    }
    pub fn capacity_frames(&self) -> usize {
        self.frames
    }

    pub fn acquire(self: &Arc<Self>) -> Option<WriteBlock> {
        Some(WriteBlock {
            data: self.free.lock().unwrap().as_mut()?.pop()?,
            pool: self.clone(),
        })
    }

    pub(crate) fn retire(&self) {
        let buffers = self.free.lock().unwrap().take();
        self.returned.notify_waiters();
        drop(buffers);
    }

    pub async fn wait_available(&self) {
        struct Waiting<'a>(&'a watch::Sender<usize>);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                self.0.send_modify(|n| *n -= 1);
            }
        }
        let mut waiting = None;
        loop {
            let changed = self.returned.notified();
            if !self
                .free
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(Vec::is_empty)
            {
                return;
            }
            if waiting.is_none()
                && let Some(count) = &self.wait_count
            {
                count.send_modify(|n| *n += 1);
                waiting = Some(Waiting(count));
            }
            changed.await;
        }
    }
}

pub struct WriteBlock {
    // All supported components fit the alignment of u32. Vec moves preserve the sample address.
    data: Vec<u32>,
    pool: Arc<BlockPool>,
}

impl WriteBlock {
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        let len = self.pool.frames * self.pool.frame_bytes;
        unsafe { slice::from_raw_parts_mut(self.data.as_mut_ptr().cast(), len) }
    }

    fn validate(&self, info: &SporeBlockInfo) -> Result<(), SporeStatus> {
        if !self.pool.mode.same_actual_mode(&info.mode) {
            return Err(SPORE_INCOMPATIBLE_FORMAT);
        }
        if info.frames == 0
            || info.frames > self.pool.frames as u64
            || info.position.checked_add(info.frames).is_none()
            || info.flags
                & !(SPORE_HAS_CENTER_HZ
                    | SPORE_HAS_TIME_NS
                    | SPORE_DISCONTINUITY
                    | SPORE_HAS_LOST_FRAMES)
                != 0
            || (info.flags & SPORE_HAS_CENTER_HZ != 0
                && (info.mode.kind() != Some(SPORE_IQ) || !info.center_hz.is_finite()))
        {
            return Err(SPORE_INVALID_CONFIG);
        }
        Ok(())
    }

    pub fn finish(self, info: SporeBlockInfo) -> Result<StreamBlock, (Self, SporeStatus)> {
        if let Err(status) = self.validate(&info) {
            return Err((self, status));
        }
        Ok(StreamBlock {
            buffer: Arc::new(self),
            info,
        })
    }
}

impl Drop for WriteBlock {
    fn drop(&mut self) {
        let mut free = self.pool.free.lock().unwrap();
        let Some(buffers) = free.as_mut() else { return };
        buffers.push(std::mem::take(&mut self.data));
        drop(free);
        self.pool.returned.notify_waiters();
    }
}

#[derive(Clone)]
pub struct StreamBlock {
    buffer: Arc<WriteBlock>,
    info: SporeBlockInfo,
}

impl StreamBlock {
    pub fn info(&self) -> SporeBlockInfo {
        self.info
    }
    pub fn bytes(&self) -> &[u8] {
        let len = self.info.frames as usize * self.buffer.pool.frame_bytes;
        unsafe { slice::from_raw_parts(self.buffer.data.as_ptr().cast(), len) }
    }
    pub fn into_write(self) -> Option<WriteBlock> {
        Arc::try_unwrap(self.buffer).ok()
    }
    pub fn mark_queue_loss(old: &Arc<Self>, next: &mut Arc<Self>) {
        let mut info = next.info;
        let mut lost = Some(old.info.frames);
        for i in [old.info, info] {
            if i.flags & SPORE_HAS_LOST_FRAMES != 0 {
                lost = lost.and_then(|n| n.checked_add(i.lost_frames));
            } else if i.flags & SPORE_DISCONTINUITY != 0 {
                lost = None;
            }
        }
        info.flags |= SPORE_DISCONTINUITY;
        if let Some(n) = lost {
            info.flags |= SPORE_HAS_LOST_FRAMES;
            info.lost_frames = n;
        } else {
            info.flags &= !SPORE_HAS_LOST_FRAMES;
            info.lost_frames = 0;
        }
        Arc::make_mut(next).info = info;
    }
}

impl fmt::Debug for StreamBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamBlock")
            .field("generation", &self.info.generation)
            .field("position", &self.info.position)
            .field("frames", &self.info.frames)
            .finish()
    }
}

impl PartialEq for StreamBlock {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loss_is_local_to_one_branch_and_unknown_counts_stay_unknown() {
        let mode = SporeMode {
            format: SPORE_FMT_F32,
            channels: 1,
            sample_rate_hz: 48_000.,
            layout: SPORE_LAYOUT_INTERLEAVED,
            scale: SPORE_SCALE_ANY,
            zero_code: 0.,
            full_scale: 0.,
        };
        let pool = BlockPool::new(mode, 2, 3).unwrap();
        let block = |flags, lost_frames| {
            let write = pool.acquire().unwrap();
            Arc::new(
                write
                    .finish(SporeBlockInfo {
                        mode,
                        frames: 2,
                        generation: 1,
                        position: 0,
                        flags,
                        lost_frames,
                        center_hz: 0.,
                        time_ns: 0,
                    })
                    .map_err(|(_, s)| s)
                    .unwrap(),
            )
        };
        let known = SPORE_DISCONTINUITY | SPORE_HAS_LOST_FRAMES;
        let original = block(0, 0);
        let mut branch = original.clone();
        StreamBlock::mark_queue_loss(&block(known, 4), &mut branch);
        StreamBlock::mark_queue_loss(&block(known, 3), &mut branch);
        assert_eq!((branch.info.flags, branch.info.lost_frames), (known, 11));
        assert_eq!(original.info.flags, 0);
        assert_eq!(original.bytes().as_ptr(), branch.bytes().as_ptr());
        for old in [block(SPORE_DISCONTINUITY, 0), block(known, u64::MAX)] {
            let mut next = branch.clone();
            StreamBlock::mark_queue_loss(&old, &mut next);
            assert_eq!(next.info.flags, SPORE_DISCONTINUITY);
            assert_eq!(next.info.lost_frames, 0);
        }
    }

    #[test]
    fn all_sample_formats_size_frames_and_reject_invalid_publications() {
        for (format, bytes) in [
            (SPORE_FMT_CS8, 2),
            (SPORE_FMT_CU8, 2),
            (SPORE_FMT_CS16, 4),
            (SPORE_FMT_CF32, 8),
            (SPORE_FMT_F32, 4),
            (SPORE_FMT_S16, 2),
        ] {
            let mode = SporeMode {
                format,
                channels: 2,
                sample_rate_hz: 44100.,
                layout: SPORE_LAYOUT_INTERLEAVED,
                scale: SPORE_SCALE_ANY,
                zero_code: 0.,
                full_scale: 0.,
            };
            let pool = BlockPool::new(mode, 3, 1).unwrap();
            let mut writer = pool.acquire().unwrap();
            assert_eq!(writer.bytes_mut().len(), 3 * 2 * bytes);
            assert!(writer.bytes_mut().as_ptr().cast::<u32>().is_aligned());
            let mut info = SporeBlockInfo {
                mode,
                frames: 4,
                generation: 3,
                position: 2,
                flags: 0,
                center_hz: 0.,
                time_ns: 0,
                lost_frames: 0,
            };
            let (writer, status) = writer.finish(info).unwrap_err();
            assert_eq!(status, SPORE_INVALID_CONFIG);
            info.frames = 1;
            info.mode.channels = 7;
            let (writer, status) = writer.finish(info).unwrap_err();
            assert_eq!(status, SPORE_INCOMPATIBLE_FORMAT);
            info.mode = mode;
            if mode.kind() == Some(SPORE_PCM) {
                info.flags = SPORE_HAS_CENTER_HZ;
                assert_eq!(writer.validate(&info), Err(SPORE_INVALID_CONFIG));
                info.flags = 0;
            }
            let block = writer.finish(info).map_err(|(_, s)| s).unwrap();
            assert_eq!(block.bytes().len(), 2 * bytes);
            assert_eq!(block.info().generation, 3);
            assert!(pool.acquire().is_none());
            drop(block);
            assert!(pool.acquire().is_some());
        }
    }
}
