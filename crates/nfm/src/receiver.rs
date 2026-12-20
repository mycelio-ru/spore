use crate::{engine::Engine, plugin::PCM_HZ};
use signal_processor_sdk::{PortResult, sys::*};

pub(super) struct Receiver {
    engine: Engine,
    factor: usize,
    skip: usize,
    expected_input: Option<u64>,
    generation: u64,
    offset: Option<f64>,
    gap: bool,
    lost: Option<u64>,
    pub next_pcm: u64,
}

impl Receiver {
    pub fn new(rate: u32) -> PortResult<Self> {
        Ok(Self {
            engine: Engine::new(rate)?,
            factor: (rate / PCM_HZ) as usize,
            skip: 0,
            expected_input: None,
            generation: 0,
            offset: None,
            gap: false,
            lost: None,
            next_pcm: 0,
        })
    }

    pub fn begin(&mut self, info: &SporeBlockInfo, station: i64) -> PortResult<()> {
        let offset = station as f64 - info.center_hz;
        let same_generation = self.generation == info.generation;
        if self.offset != Some(offset)
            || !same_generation
            || self.expected_input != Some(info.position)
            || info.flags & SPORE_DISCONTINUITY != 0
        {
            let factor = self.factor as u64;
            let position = info.position.div_ceil(factor);
            // Old partial groups cannot straddle a gap. Resume on the original PCM sample grid.
            self.skip = ((factor - info.position % factor) % factor) as usize;
            if info.flags & SPORE_HAS_LOST_FRAMES != 0 && !(self.gap && self.lost.is_none()) {
                let before = if self.expected_input.is_some() && same_generation {
                    self.next_pcm
                } else {
                    info.position.saturating_sub(info.lost_frames) / factor
                };
                self.lost = position
                    .checked_sub(before)
                    .and_then(|n| n.checked_add(self.lost.unwrap_or(0)));
            } else {
                self.lost = None;
            }
            self.gap |= self.expected_input.is_some() || info.flags & SPORE_DISCONTINUITY != 0;
            self.next_pcm = position;
            self.engine.reset(offset)?;
            self.offset = Some(offset);
            self.generation = info.generation;
        }
        self.expected_input = Some(
            info.position
                .checked_add(info.frames)
                .ok_or(SPORE_INVALID_CONFIG)?,
        );
        Ok(())
    }

    pub fn align<'a>(&mut self, samples: &'a [[u8; 2]]) -> &'a [[u8; 2]] {
        let skipped = self.skip.min(samples.len());
        self.skip -= skipped;
        &samples[skipped..]
    }

    pub fn input_capacity(&self, output_frames: usize) -> usize {
        output_frames.saturating_mul(self.factor) - self.engine.partial()
    }

    pub fn decode(
        &mut self,
        input: &[[u8; 2]],
        min_power: f32,
        pcm: &mut [[u8; 4]],
        carrier: Option<&mut [[u8; 4]]>,
    ) -> PortResult<usize> {
        let count = self.engine.decode(input, min_power, pcm, carrier)?;
        self.next_pcm += count as u64;
        Ok(count)
    }

    pub fn header(&mut self, position: u64, frames: usize, mode: SporeMode) -> SporeBlockInfo {
        let flags = if std::mem::take(&mut self.gap) {
            SPORE_DISCONTINUITY
        } else {
            0
        };
        let lost = self.lost.take();
        SporeBlockInfo {
            mode,
            position,
            frames: frames as u64,
            generation: self.generation,
            flags: flags
                | if lost.is_some() {
                    SPORE_HAS_LOST_FRAMES
                } else {
                    0
                },
            lost_frames: lost.unwrap_or(0),
            center_hz: 0.,
            time_ns: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::{PCM, iq};

    fn info(position: u64, frames: u64) -> SporeBlockInfo {
        SporeBlockInfo {
            mode: iq(192_000),
            center_hz: 433_500_000.,
            position,
            frames,
            flags: SPORE_HAS_CENTER_HZ,
            generation: 1,
            time_ns: 0,
            lost_frames: 0,
        }
    }

    fn feed(
        rx: &mut Receiver,
        block: SporeBlockInfo,
        bytes: &[[u8; 2]],
    ) -> (Vec<[u8; 4]>, Option<SporeBlockInfo>) {
        rx.begin(&block, 433_512_500).unwrap();
        let data = rx.align(bytes);
        let mut pcm = vec![[0; 4]; data.len().div_ceil(4) + 1];
        let first = rx.next_pcm;
        let frames = rx.decode(data, 0., &mut pcm, None).unwrap();
        pcm.truncate(frames);
        (pcm, (frames != 0).then(|| rx.header(first, frames, PCM)))
    }

    #[test]
    fn gap_at_an_unaligned_input_discards_partial_group_and_resets_fm_and_filter() {
        let mut streaming = Receiver::new(192_000).unwrap();
        feed(&mut streaming, info(0, 327), &[[95, 10]; 327]);
        let mut gap = info(333, 2);
        gap.flags |= SPORE_DISCONTINUITY | SPORE_HAS_LOST_FRAMES;
        gap.lost_frames = 6;
        assert!(feed(&mut streaming, gap, &[[1, 2]; 2]).1.is_none());
        let next = info(335, 501);
        let signal: Vec<_> = (0..501).map(|i| [(i * 3) as u8, (i * 7) as u8]).collect();
        let (after_gap, header) = feed(&mut streaming, next, &signal);
        let mut fresh = Receiver::new(192_000).unwrap();
        let (reference, _) = feed(&mut fresh, next, &signal);
        assert_eq!(after_gap, reference);
        let header = header.unwrap();
        assert_eq!(header.flags, SPORE_DISCONTINUITY | SPORE_HAS_LOST_FRAMES);
        assert_eq!(
            (header.position, header.frames, header.lost_frames),
            (84, 125, 3)
        );
        assert_eq!(
            feed(&mut streaming, info(836, 4), &[[1, 2]; 4])
                .1
                .unwrap()
                .flags,
            0
        );
    }
}
