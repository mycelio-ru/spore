use crate::{Error, Result};
use crate::{PcmFormat, PcmMode};
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_ulong, c_void};

type Handle = *mut c_void;
native_api::native_api!("libasound.so.2",
    snd_pcm_open: fn(*mut Handle, *const c_char, c_int, c_int) -> c_int,
    snd_pcm_format_value: fn(*const c_char) -> c_int,
    snd_pcm_set_params: fn(Handle, c_int, c_int, u32, u32, c_int, u32) -> c_int,
    snd_pcm_hw_params_malloc: fn(*mut Handle) -> c_int,
    snd_pcm_hw_params_free: fn(Handle),
    snd_pcm_hw_params_current: fn(Handle, Handle) -> c_int,
    snd_pcm_hw_params_get_channels: fn(Handle, *mut u32) -> c_int,
    snd_pcm_hw_params_get_rate: fn(Handle, *mut u32, *mut c_int) -> c_int,
    snd_pcm_hw_params_get_format: fn(Handle, *mut c_int) -> c_int,
    snd_pcm_get_params: fn(Handle, *mut c_ulong, *mut c_ulong) -> c_int,
    snd_pcm_start: fn(Handle) -> c_int,
    snd_pcm_readi: fn(Handle, *mut c_void, c_ulong) -> c_long,
    snd_pcm_writei: fn(Handle, *const c_void, c_ulong) -> c_long,
    snd_pcm_recover: fn(Handle, c_int, c_int) -> c_int,
    snd_pcm_wait: fn(Handle, c_int) -> c_int,
    snd_pcm_drain: fn(Handle) -> c_int,
    snd_pcm_drop: fn(Handle) -> c_int,
    snd_pcm_close: fn(Handle) -> c_int,
    snd_strerror: fn(c_int) -> *const c_char,
);
const PLAYBACK: c_int = 0;
const CAPTURE: c_int = 1;
const OVERRUN: c_int = -32;
const INTERRUPTED: c_int = -4;
const NONBLOCK: c_int = 1;
const RW_INTERLEAVED: c_int = 3;
const AGAIN: c_int = -11;

pub(super) struct Pcm {
    _lease: crate::device::Lease,
    width: usize,
    api: &'static Api,
    handle: Handle,
}

// A handle moves to one worker. All I/O requires exclusive access.
unsafe impl Send for Pcm {}

impl Drop for Pcm {
    fn drop(&mut self) {
        unsafe {
            (self.api.snd_pcm_drop)(self.handle);
            (self.api.snd_pcm_close)(self.handle);
        }
    }
}

impl Api {
    fn check(&self, status: c_int) -> Result<()> {
        if status < 0 {
            let msg = unsafe { CStr::from_ptr((self.snd_strerror)(status)) };
            return Err(Error::Alsa(msg.to_string_lossy().into_owned()));
        }
        Ok(())
    }
}

impl Pcm {
    pub fn input(device: &crate::Device, mode: PcmMode) -> Result<Self> {
        Self::open(device, mode, CAPTURE)
    }

    pub fn output(device: &crate::Device, mode: PcmMode) -> Result<Self> {
        Self::open(device, mode, PLAYBACK)
    }

    fn open(device: &crate::Device, mode: PcmMode, direction: c_int) -> Result<Self> {
        let api = Api::get()?;
        let name = CString::new(device.name())?;
        let lease = device.acquire()?;
        let format = match (mode.format, cfg!(target_endian = "little")) {
            (PcmFormat::F32, true) => c"FLOAT_LE",
            (PcmFormat::F32, false) => c"FLOAT_BE",
            (PcmFormat::S16, true) => c"S16_LE",
            (PcmFormat::S16, false) => c"S16_BE",
        };
        let width = mode.frame_bytes()?;
        let mut handle = std::ptr::null_mut();
        unsafe {
            api.check((api.snd_pcm_open)(
                &mut handle,
                name.as_ptr(),
                direction,
                NONBLOCK,
            ))?;
            let pcm = Self {
                api,
                handle,
                width,
                _lease: lease,
            };
            let format = (api.snd_pcm_format_value)(format.as_ptr());
            api.check((api.snd_pcm_set_params)(
                handle,
                format,
                RW_INTERLEAVED,
                mode.channels,
                mode.sample_rate_hz,
                0,
                40_000,
            ))?;
            pcm.verify(mode, format)?;
            Ok(pcm)
        }
    }

    fn verify(&self, mode: PcmMode, expected: c_int) -> Result<()> {
        let api = self.api;
        let mut params = std::ptr::null_mut();
        let (mut format, mut channels, mut rate) = (0, 0, 0);
        unsafe {
            api.check((api.snd_pcm_hw_params_malloc)(&mut params))?;
            let result = api
                .check((api.snd_pcm_hw_params_current)(self.handle, params))
                .and_then(|_| api.check((api.snd_pcm_hw_params_get_format)(params, &mut format)))
                .and_then(|_| {
                    api.check((api.snd_pcm_hw_params_get_channels)(params, &mut channels))
                })
                .and_then(|_| {
                    api.check((api.snd_pcm_hw_params_get_rate)(
                        params,
                        &mut rate,
                        std::ptr::null_mut(),
                    ))
                });
            (api.snd_pcm_hw_params_free)(params);
            result?;
        }
        if !(format == expected && channels == mode.channels && rate == mode.sample_rate_hz) {
            return Err(Error::UnexpectedMode(format, channels, rate));
        }
        Ok(())
    }

    pub fn period_frames(&self) -> Result<usize> {
        let (mut size, mut period) = (0, 0);
        self.api
            .check(unsafe { (self.api.snd_pcm_get_params)(self.handle, &mut size, &mut period) })?;
        if !(period > 0 && period <= size) {
            return Err(Error::InvalidPeriod);
        }
        Ok(period as usize)
    }

    pub fn start(&mut self) -> Result<()> {
        self.api
            .check(unsafe { (self.api.snd_pcm_start)(self.handle) })
    }

    fn frames(&self, len: usize) -> Result<c_ulong> {
        if !(len > 0 && len.is_multiple_of(self.width)) {
            return Err(Error::PartialFrame);
        }
        Ok((len / self.width).try_into()?)
    }

    pub fn read(&mut self, bytes: &mut [u8], gap: &mut bool) -> Result<usize> {
        let frames = self.frames(bytes.len())?;
        let n = unsafe { (self.api.snd_pcm_readi)(self.handle, bytes.as_mut_ptr().cast(), frames) };
        if n > 0 {
            if n as c_ulong > frames {
                return Err(Error::ReadCount);
            }
            return Ok(n as usize);
        }
        let status = match n as c_int {
            AGAIN | 0 => unsafe { (self.api.snd_pcm_wait)(self.handle, 20) },
            status => status,
        };
        match status {
            OVERRUN => {
                self.api
                    .check(unsafe { (self.api.snd_pcm_recover)(self.handle, status, 1) })?;
                self.start()?;
                *gap = true;
            }
            INTERRUPTED => (),
            other => self.api.check(other)?,
        }
        Ok(0)
    }

    pub fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        let frames = self.frames(bytes.len())?;
        let n = unsafe { (self.api.snd_pcm_writei)(self.handle, bytes.as_ptr().cast(), frames) };
        if n > 0 {
            if n as c_ulong > frames {
                return Err(Error::WriteCount);
            }
            return Ok(n as usize);
        }
        let status = match n as c_int {
            AGAIN | 0 => unsafe { (self.api.snd_pcm_wait)(self.handle, 20) },
            status => status,
        };
        if status < 0 {
            self.api
                .check(unsafe { (self.api.snd_pcm_recover)(self.handle, status, 1) })?;
        }
        Ok(0)
    }

    pub fn drain(&mut self) -> Result<bool> {
        let status = unsafe { (self.api.snd_pcm_drain)(self.handle) };
        if status == AGAIN {
            return Ok(false);
        }
        self.api.check(status)?;
        Ok(true)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::{AudioInput, AudioOutput, Capture};
    use std::sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    };

    const MONO: PcmMode = PcmMode {
        format: PcmFormat::F32,
        channels: 1,
        sample_rate_hz: 48_000,
    };

    #[test]
    fn capture_marks_one_gap_after_overrun_and_reports_disconnect() -> Result<()> {
        // Keep real ALSA setup, recovery and release. Only the read results are scripted.
        unsafe extern "C" fn read(_: Handle, _: Handle, _: c_ulong) -> c_long {
            static CALL: AtomicUsize = AtomicUsize::new(0);
            match CALL.fetch_add(1, Ordering::Relaxed) {
                0 => OVERRUN.into(),
                1 => AGAIN.into(),
                2 => 32,
                3 => 12,
                _ => -19, // ENODEV
            }
        }
        if Api::get().is_err() {
            return Ok(());
        }
        let mut input = AudioInput::open(&crate::Device::new("null"), MONO)?;
        static TEST_API: OnceLock<Api> = OnceLock::new();
        input.pcm.api = TEST_API.get_or_init(|| Api {
            snd_pcm_readi: read,
            ..Api::load().unwrap()
        });
        input.start()?;
        let mut bytes = [0; 128];
        assert!(input.read(&mut bytes[..3]).is_err());
        assert_eq!(input.read(&mut bytes)?, None);
        assert_eq!(input.read(&mut bytes)?, None);
        assert_eq!(
            input.read(&mut bytes)?,
            Some(Capture {
                frames: 32,
                discontinuity: true
            })
        );
        assert_eq!(
            input.read(&mut bytes)?,
            Some(Capture {
                frames: 12,
                discontinuity: false
            })
        );
        assert!(
            input
                .read(&mut bytes)
                .unwrap_err()
                .to_string()
                .contains("ALSA")
        );
        Ok(())
    }

    #[test]
    fn output_returns_partial_frame_counts_and_drains() -> Result<()> {
        unsafe extern "C" fn write(_: Handle, _: *const c_void, frames: c_ulong) -> c_long {
            frames.min(3) as c_long
        }
        if Api::get().is_err() {
            return Ok(());
        }
        let mut out = AudioOutput::open(
            &crate::Device::new("null"),
            PcmMode {
                channels: 2,
                ..MONO
            },
        )?;
        static TEST_API: OnceLock<Api> = OnceLock::new();
        out.0.api = TEST_API.get_or_init(|| Api {
            snd_pcm_writei: write,
            ..Api::load().unwrap()
        });
        assert!(out.write(&[0; 4]).is_err());
        assert_eq!(out.write(&[0; 32])?, 3);
        assert_eq!(out.write(&[0; 8])?, 1);
        assert!(out.drain()?);
        Ok(())
    }
}
