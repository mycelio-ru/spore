//! Raw bindings to the Spore DSP C ABI.
#![allow(non_upper_case_globals, non_camel_case_types, non_snake_case)]
include!("bindings.rs");

impl SporeMode {
    pub fn kind(&self) -> Option<u32> {
        match self.format {
            SPORE_FMT_CS8 | SPORE_FMT_CU8 | SPORE_FMT_CS16 | SPORE_FMT_CF32 => Some(SPORE_IQ),
            SPORE_FMT_F32 | SPORE_FMT_S16 => Some(SPORE_PCM),
            _ => None,
        }
    }

    /// Size of one complete interleaved frame, including every channel.
    pub fn frame_bytes(&self) -> Option<usize> {
        if self.layout != SPORE_LAYOUT_INTERLEAVED || self.channels == 0 {
            return None;
        }
        let bytes: usize = match self.format {
            SPORE_FMT_CS8 | SPORE_FMT_CU8 | SPORE_FMT_S16 => 2,
            SPORE_FMT_CS16 | SPORE_FMT_F32 => 4,
            SPORE_FMT_CF32 => 8,
            _ => return None,
        };
        bytes.checked_mul(self.channels as usize)
    }

    /// The receiver can use wildcards from a port descriptor. The argument is an actual mode.
    pub fn accepts(&self, actual: &Self) -> bool {
        self.format == actual.format
            && self.layout == actual.layout
            && (self.channels == 0 || self.channels == actual.channels)
            && (self.sample_rate_hz == 0.0 || self.sample_rate_hz == actual.sample_rate_hz)
            && match self.scale {
                SPORE_SCALE_ANY => true,
                SPORE_SCALE_KNOWN => actual.scale == SPORE_SCALE_EXACT,
                SPORE_SCALE_EXACT => {
                    actual.scale == SPORE_SCALE_EXACT
                        && self.zero_code == actual.zero_code
                        && self.full_scale == actual.full_scale
                }
                _ => false,
            }
    }

    pub fn same_actual_mode(&self, other: &Self) -> bool {
        self.scale == other.scale
            && self.channels == other.channels
            && self.sample_rate_hz == other.sample_rate_hz
            && self.accepts(other)
    }
}
