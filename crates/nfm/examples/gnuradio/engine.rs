use crate::plugin::iq;
use signal_processor_sdk::{PortResult, sys::*};
use std::ffi::c_void;

pub const MODES: &[SporeMode] = &[iq(192_000)];

#[link(name = "nfm_graph", kind = "static")]
#[link(name = "gnuradio-filter")]
#[link(name = "gnuradio-analog")]
#[link(name = "gnuradio-runtime")]
#[link(name = "gnuradio-pmt")]
#[link(name = "fmt")]
#[link(name = "stdc++")]
unsafe extern "C" {
    fn nfm_open(offset: f64) -> *mut c_void;
    fn nfm_close(graph: *mut c_void);
    fn nfm_process(
        graph: *mut c_void,
        iq: *const u8,
        frames: usize,
        threshold: f32,
        pcm: *mut u8,
        carrier: *mut u8,
        expected: usize,
    ) -> bool;
}

pub struct Engine {
    graph: *mut c_void,
    partial: usize,
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe { nfm_close(self.graph) };
    }
}

impl Engine {
    pub fn new(rate: u32) -> PortResult<Self> {
        if rate != 192_000 {
            return Err(SPORE_INCOMPATIBLE_FORMAT);
        }
        Ok(Self {
            graph: std::ptr::null_mut(),
            partial: 0,
        })
    }

    pub fn reset(&mut self, offset: f64) -> PortResult<()> {
        // Rebuild on a gap or retune to discard both FIR history and the previous FM phase.
        unsafe {
            nfm_close(self.graph);
            self.graph = nfm_open(offset);
        }
        self.partial = 0;
        if self.graph.is_null() {
            return Err(SPORE_INTERNAL_ERROR);
        }
        Ok(())
    }

    pub fn partial(&self) -> usize {
        self.partial
    }

    pub fn decode(
        &mut self,
        input: &[[u8; 2]],
        min_power: f32,
        pcm: &mut [[u8; 4]],
        carrier: Option<&mut [[u8; 4]]>,
    ) -> PortResult<usize> {
        let frames = input.len() + self.partial;
        let expected = frames / 4;
        if self.graph.is_null()
            || expected > pcm.len()
            || carrier.as_ref().is_some_and(|m| expected > m.len())
        {
            return Err(SPORE_INVALID_CONFIG);
        }
        // The graph borrows both slices only inside this call, including on timeout.
        let ok = unsafe {
            nfm_process(
                self.graph,
                input.as_ptr().cast(),
                input.len(),
                min_power,
                pcm.as_mut_ptr().cast(),
                carrier.map_or(std::ptr::null_mut(), |m| m.as_mut_ptr().cast()),
                expected,
            )
        };
        if !ok {
            return Err(SPORE_INTERNAL_ERROR);
        }
        self.partial = frames % 4;
        Ok(expected)
    }
}
