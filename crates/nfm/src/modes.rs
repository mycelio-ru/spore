use signal_processor_sdk::sys::*;

pub(crate) const PCM_HZ: u32 = 48_000;
pub(crate) const PCM: SporeMode = SporeMode {
    format: SPORE_FMT_F32,
    channels: 1,
    sample_rate_hz: PCM_HZ as f64,
    layout: SPORE_LAYOUT_INTERLEAVED,
    scale: SPORE_SCALE_ANY,
    zero_code: 0.,
    full_scale: 0.,
};

pub(crate) const fn iq(rate: u32) -> SporeMode {
    SporeMode {
        format: SPORE_FMT_CS8,
        sample_rate_hz: rate as f64,
        scale: SPORE_SCALE_EXACT,
        zero_code: 0.,
        full_scale: 128.,
        ..PCM
    }
}
