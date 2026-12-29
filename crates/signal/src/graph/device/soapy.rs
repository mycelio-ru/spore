use crate::Result;
use crate::processor::Stream;
use signal_processor_abi::*;
use std::{
    collections::BTreeSet,
    ffi::{CStr, CString, c_char, c_int, c_long, c_void},
    ptr,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::sync::{oneshot, watch};

type Handle = *mut c_void;
const TX: c_int = 0;
const RX: c_int = 1;
const TIMEOUT: c_int = -1;
const OVERFLOW: c_int = -4;
const NOT_SUPPORTED: c_int = -5;
const UNDERFLOW: c_int = -7;
const HAS_TIME: c_int = 1 << 2;
const END_ABRUPT: c_int = 1 << 3;

#[repr(C)]
struct Kwargs {
    size: usize,
    keys: *const *const c_char,
    values: *const *const c_char,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Range {
    min: f64,
    max: f64,
    step: f64,
}

native_api::native_api!("libSoapySDR.so.0.8",
    SoapySDRDevice_make: fn(*const Kwargs) -> Handle,
    SoapySDRDevice_unmake: fn(Handle) -> c_int,
    SoapySDRDevice_lastError: fn() -> *const c_char,
    SoapySDRDevice_lastStatus: fn() -> c_int,
    SoapySDRDevice_getNumChannels: fn(Handle, c_int) -> usize,
    SoapySDRDevice_getNativeStreamFormat: fn(Handle, c_int, usize, *mut f64) -> *mut c_char,
    SoapySDRDevice_getSampleRateRange: fn(Handle, c_int, usize, *mut usize) -> *mut Range,
    SoapySDRDevice_setSampleRate: fn(Handle, c_int, usize, f64) -> c_int,
    SoapySDRDevice_getSampleRate: fn(Handle, c_int, usize) -> f64,
    SoapySDRDevice_setFrequency: fn(Handle, c_int, usize, f64, *const Kwargs) -> c_int,
    SoapySDRDevice_getFrequency: fn(Handle, c_int, usize) -> f64,
    SoapySDRDevice_setGain: fn(Handle, c_int, usize, f64) -> c_int,
    SoapySDRDevice_getGain: fn(Handle, c_int, usize) -> f64,
    SoapySDRDevice_setupStream: fn(Handle, c_int, *const c_char, *const usize, usize, *const Kwargs) -> Handle,
    SoapySDRDevice_getStreamMTU: fn(Handle, Handle) -> usize,
    SoapySDRDevice_activateStream: fn(Handle, Handle, c_int, i64, usize) -> c_int,
    SoapySDRDevice_readStream: fn(Handle, Handle, *const Handle, usize, *mut c_int, *mut i64, c_long) -> c_int,
    SoapySDRDevice_writeStream: fn(Handle, Handle, *const *const c_void, usize, *mut c_int, i64, c_long) -> c_int,
    SoapySDRDevice_readStreamStatus: fn(Handle, Handle, *mut usize, *mut c_int, *mut i64, c_long) -> c_int,
    SoapySDRDevice_deactivateStream: fn(Handle, Handle, c_int, i64) -> c_int,
    SoapySDRDevice_closeStream: fn(Handle, Handle) -> c_int,
    SoapySDR_errToStr: fn(c_int) -> *const c_char,
    SoapySDR_free: fn(Handle),
);

#[derive(Clone)]
pub(crate) struct Settings {
    args: Vec<(CString, CString)>,
    pub center: Option<f64>,
}

impl Settings {
    pub fn new(options: &toml::Table) -> Result<Self> {
        let mut args = Vec::new();
        for (key, value) in options {
            let value = match value {
                toml::Value::String(s) => s.clone(),
                toml::Value::Integer(v) => v.to_string(),
                toml::Value::Boolean(v) => v.to_string(),
                toml::Value::Float(v) if v.is_finite() => v.to_string(),
                _ => {
                    return Err(crate::Error::SoapyOption(format!(
                        "expected a scalar SoapySDR option '{key}'"
                    )));
                }
            };
            args.push((CString::new(key.as_str())?, CString::new(value)?));
        }
        Ok(Self { args, center: None })
    }

    pub fn open(&self, modes: &[SporeMode]) -> Result<RadioStream> {
        let center = self.center.ok_or(crate::Error::RxFrequency)?;
        self.open_stream(RX, center, modes)
    }

    pub fn open_tx(&self, center: f64, mode: SporeMode) -> Result<RadioStream> {
        if mode.scale != SPORE_SCALE_EXACT {
            return Err(crate::Error::TxSource);
        }
        self.open_stream(TX, center, &[mode])
    }

    fn open_stream(
        &self,
        direction: c_int,
        center: f64,
        modes: &[SporeMode],
    ) -> Result<RadioStream> {
        #[cfg(target_os = "linux")]
        if self
            .args
            .iter()
            .any(|(k, v)| k.as_bytes() == b"driver" && v.as_bytes() == b"hackrf")
        {
            if !(std::path::Path::new("/dev/bus/usb").exists()) {
                return Err(crate::Error::Usb);
            }
        }
        let api = Api::get()?;
        let keys: Vec<_> = self.args.iter().map(|(k, _)| k.as_ptr()).collect();
        let values: Vec<_> = self.args.iter().map(|(_, v)| v.as_ptr()).collect();
        let args = Kwargs {
            size: keys.len(),
            keys: keys.as_ptr(),
            values: values.as_ptr(),
        };
        // Soapy copies these strings during make. Repeated makes can return the same device.
        let device = unsafe { (api.SoapySDRDevice_make)(&args) };
        if device.is_null() {
            return Err(crate::Error::OpenRadio(format!(
                "open radio: {}",
                api.error()
            )));
        }
        if !OWNERS.lock().unwrap().insert(device.addr()) {
            unsafe {
                (api.SoapySDRDevice_unmake)(device);
            }
            return Err(crate::Error::DeviceOwned);
        }
        let mut radio = RadioStream {
            api,
            device,
            stream: ptr::null_mut(),
            active: false,
            frames: 0,
            center: 0.,
            mode: SporeMode {
                format: SPORE_FMT_CS8,
                channels: 1,
                sample_rate_hz: 0.,
                layout: SPORE_LAYOUT_INTERLEAVED,
                scale: SPORE_SCALE_EXACT,
                zero_code: 0.,
                full_scale: 0.,
            },
        };
        radio.configure(direction, center, modes)?;
        Ok(radio)
    }
}

impl Api {
    fn error(&self) -> String {
        let message = unsafe { (self.SoapySDRDevice_lastError)() };
        if message.is_null() || unsafe { *message == 0 } {
            return "SoapySDR error".into();
        }
        unsafe { CStr::from_ptr(message) }
            .to_string_lossy()
            .into_owned()
    }
    fn status_error(&self, status: c_int) -> String {
        // lastError describes C++ exceptions only. Normal stream errors carry their own code.
        if status < 0 && unsafe { (self.SoapySDRDevice_lastStatus)() } == 0 {
            let code = unsafe { (self.SoapySDR_errToStr)(status) };
            if !code.is_null() {
                return unsafe { CStr::from_ptr(code) }
                    .to_string_lossy()
                    .into_owned();
            }
        }
        self.error()
    }

    fn check(&self, status: c_int, operation: &str) -> Result<()> {
        if status != 0 {
            return Err(crate::Error::RadioOperation(format!(
                "SoapySDR {operation} failed ({status}): {}",
                self.status_error(status)
            )));
        }
        Ok(())
    }
}

static OWNERS: Mutex<BTreeSet<usize>> = Mutex::new(BTreeSet::new());

pub(crate) struct RadioStream {
    api: &'static Api,
    device: Handle,
    stream: Handle,
    active: bool,
    pub mode: SporeMode,
    pub frames: usize,
    pub center: f64,
}
// Exclusive ownership moves from configuration to a single radio worker before stream activation.
unsafe impl Send for RadioStream {}

impl Drop for RadioStream {
    fn drop(&mut self) {
        unsafe {
            if self.active {
                (self.api.SoapySDRDevice_deactivateStream)(self.device, self.stream, 0, 0);
            }
            if !self.stream.is_null() {
                (self.api.SoapySDRDevice_closeStream)(self.device, self.stream);
            }
            (self.api.SoapySDRDevice_unmake)(self.device);
        }
        OWNERS.lock().unwrap().remove(&self.device.addr());
    }
}

impl RadioStream {
    fn configure(&mut self, direction: c_int, center: f64, modes: &[SporeMode]) -> Result<()> {
        let label = if direction == TX { "TX" } else { "RX" };
        let api = self.api;
        let dev = self.device;
        // The returned format and ranges are owned by the caller and freed with the same ABI.
        unsafe {
            let channels = (api.SoapySDRDevice_getNumChannels)(dev, direction);
            api.check((api.SoapySDRDevice_lastStatus)(), "read channel count")?;
            if channels == 0 {
                return Err(crate::Error::ChannelsUnavailable(format!(
                    "device has no {label} channels"
                )));
            }
            let raw = (api.SoapySDRDevice_getNativeStreamFormat)(
                dev,
                direction,
                0,
                &mut self.mode.full_scale,
            );
            if raw.is_null() {
                return Err(crate::Error::NativeFormat(format!(
                    "native format: {}",
                    api.error()
                )));
            }
            let format = CStr::from_ptr(raw).to_owned();
            (api.SoapySDR_free)(raw.cast());
            if !(format.as_bytes() == b"CS8") {
                return Err(crate::Error::SampleFormat(format!(
                    "unsupported native {label} format {format:?}, expected CS8"
                )));
            }
            if !(self.mode.full_scale.is_finite() && self.mode.full_scale > 0.) {
                return Err(crate::Error::Scale);
            }
            let mut count = 0;
            let raw = (api.SoapySDRDevice_getSampleRateRange)(dev, direction, 0, &mut count);
            if raw.is_null() {
                return Err(crate::Error::SampleRates(format!(
                    "sample rates: {}",
                    api.error()
                )));
            }
            let ranges = std::slice::from_raw_parts(raw, count).to_vec();
            (api.SoapySDR_free)(raw.cast());
            let rate = choose_rate(&ranges, modes, self.mode)?;
            api.check(
                (api.SoapySDRDevice_setSampleRate)(dev, direction, 0, rate),
                "set sample rate",
            )?;
            api.check(
                (api.SoapySDRDevice_setFrequency)(dev, direction, 0, center, ptr::null()),
                "tune",
            )?;
            self.mode.sample_rate_hz = (api.SoapySDRDevice_getSampleRate)(dev, direction, 0);
            api.check((api.SoapySDRDevice_lastStatus)(), "read sample rate")?;
            self.center = (api.SoapySDRDevice_getFrequency)(dev, direction, 0);
            api.check((api.SoapySDRDevice_lastStatus)(), "read center")?;
            if !(self.center.is_finite() && self.center >= 0.) {
                return Err(crate::Error::Center(format!("invalid {label} center")));
            }
            if !(self.mode.sample_rate_hz > 0. && self.mode.sample_rate_hz.is_finite()) {
                return Err(crate::Error::Rate(format!("invalid {label} sample rate")));
            }
            if !modes.iter().any(|mode| mode.accepts(&self.mode)) {
                return Err(crate::Error::IncompatibleRate(format!(
                    "incompatible {label} sample rate: requested {rate} Hz, device selected {} Hz",
                    self.mode.sample_rate_hz
                )));
            }
            if direction == TX {
                if self.center != center {
                    return Err(crate::Error::TxCenter(format!(
                        "TX center mismatch: requested {center} Hz, device selected {} Hz",
                        self.center
                    )));
                }
                api.check((api.SoapySDRDevice_setGain)(dev, TX, 0, 0.), "set TX gain")?;
                let gain = (api.SoapySDRDevice_getGain)(dev, TX, 0);
                api.check((api.SoapySDRDevice_lastStatus)(), "read TX gain")?;
                if gain != 0. {
                    return Err(crate::Error::TxGain(format!(
                        "TX gain mismatch: expected 0 dB, device selected {gain} dB"
                    )));
                }
            }
            self.stream = (api.SoapySDRDevice_setupStream)(
                self.device,
                direction,
                c"CS8".as_ptr(),
                &0,
                1,
                ptr::null(),
            );
            if self.stream.is_null() {
                return Err(crate::Error::Setup(format!(
                    "setup {label}: {}",
                    api.error()
                )));
            }
            let mtu = (api.SoapySDRDevice_getStreamMTU)(dev, self.stream);
            api.check((api.SoapySDRDevice_lastStatus)(), "read stream MTU")?;
            if mtu == 0 {
                return Err(crate::Error::Mtu(format!("invalid {label} MTU")));
            }
            // Size reads to the driver transfer so one USB burst cannot overrun a short queue.
            self.frames = mtu.min(262_144);
        }
        Ok(())
    }

    fn activate(&mut self, operation: &str) -> Result<()> {
        self.api.check(
            unsafe { (self.api.SoapySDRDevice_activateStream)(self.device, self.stream, 0, 0, 0) },
            operation,
        )?;
        self.active = true;
        Ok(())
    }

    pub fn transmit(
        mut self,
        stream: &Stream,
        mut stop: watch::Receiver<bool>,
        ready: oneshot::Sender<()>,
        permit: oneshot::Receiver<()>,
        mut owner: watch::Receiver<()>,
    ) -> Result<()> {
        if ready.send(()).is_err() {
            return Ok(());
        }
        let mut frames = 0u64;
        let mut underflows = 0u64;
        let mut first_underflow_report_ms = None;
        let mut poll_status = true;
        let mut started = None;
        // Never activate during startup. A failed start drops the permit.
        let result = futures_lite::future::block_on(async {
            tokio::select! {
                biased;
                _ = stop.wait_for(|s| *s) => return Ok(()),
                _ = owner.changed() => return Ok(()),
                grant = permit => if grant.is_err() { return Ok(()) },
            }
            let mut expected = None;
            loop {
                let block = tokio::select! {
                    biased;
                    _ = stop.wait_for(|s| *s) => break,
                    _ = owner.changed() => break,
                    _ = tokio::time::sleep(Duration::from_secs(2)), if self.active => return Err(crate::Error::TxInputTimeout),
                    block = stream.recv() => match block {
                        Ok(block) => block,
                        Err(SPORE_EOF | SPORE_CANCELLED) => break,
                        Err(status) => return Err(crate::Error::TxStatus(format!("TX input failed with status {status}"))),
                    },
                };
                let info = block.info();
                if !(info.flags & (SPORE_DISCONTINUITY | SPORE_HAS_LOST_FRAMES) == 0
                    && expected.is_none_or(|position| position == info.position))
                {
                    return Err(crate::Error::Discontinuity(format!(
                        "TX discontinuity at frame {}",
                        info.position
                    )));
                };
                expected = Some(info.position + info.frames);
                let mut bytes = block.bytes();
                let mut progress = Instant::now();
                while !bytes.is_empty() {
                    if *stop.borrow() || !matches!(owner.has_changed(), Ok(false)) {
                        return Ok(());
                    }
                    if !self.active {
                        self.activate("activate TX")?;
                        started = Some(Instant::now());
                    }
                    let count = self.frames.min(bytes.len() / 2);
                    let buffer = bytes.as_ptr().cast();
                    let mut flags = 0;
                    let written = unsafe {
                        (self.api.SoapySDRDevice_writeStream)(
                            self.device,
                            self.stream,
                            &buffer,
                            count,
                            &mut flags,
                            0,
                            50_000,
                        )
                    };
                    if written == 0
                        || (written == TIMEOUT
                            && unsafe { (self.api.SoapySDRDevice_lastStatus)() } == 0)
                    {
                        if progress.elapsed() >= Duration::from_secs(2) {
                            return Err(crate::Error::TxTimeout);
                        }
                        if written == 0 {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        continue;
                    }
                    if written <= 0 {
                        return Err(crate::Error::WriteStream(format!(
                            "SoapySDR writeStream failed ({written}): {}",
                            self.api.status_error(written)
                        )));
                    }
                    if written as usize > count {
                        return Err(crate::Error::WriteCount(format!(
                            "invalid TX write count {written}"
                        )));
                    }
                    bytes = &bytes[written as usize * 2..];
                    if frames == 0 {
                        tracing::info!(
                            center_hz = self.center,
                            sample_rate_hz = self.mode.sample_rate_hz,
                            gain_db = 0,
                            mtu = self.frames,
                            "SoapySDR TX active"
                        );
                    }
                    frames += written as u64;
                    progress = Instant::now();
                }
                // Drivers can report asynchronous TX faults separately from writeStream.
                if poll_status {
                    let code = unsafe {
                        (self.api.SoapySDRDevice_readStreamStatus)(
                            self.device,
                            self.stream,
                            &mut 0,
                            &mut 0,
                            &mut 0,
                            0,
                        )
                    };
                    self.api.check(
                        unsafe { (self.api.SoapySDRDevice_lastStatus)() },
                        "read TX status",
                    )?;
                    match code {
                        0 | TIMEOUT => (),
                        UNDERFLOW => {
                            if underflows == 0 {
                                first_underflow_report_ms =
                                    started.map(|t| t.elapsed().as_millis());
                            }
                            underflows += 1;
                        }
                        NOT_SUPPORTED => poll_status = false,
                        _ => self.api.check(code, "TX status")?,
                    }
                }
            }
            Ok(())
        });
        if let Some(started) = started {
            let code = unsafe {
                (self.api.SoapySDRDevice_deactivateStream)(self.device, self.stream, 0, 0)
            };
            self.active = code != 0; // Drop retries on failure.
            if let Err(e) = self.api.check(code, "deactivate TX") {
                return match result {
                    Ok(()) => Err(e),
                    Err(cause) => Err(crate::Error::Rollback(e.to_string(), Box::new(cause))),
                };
            }
            tracing::info!(
                frames,
                underflows = poll_status.then_some(underflows),
                first_underflow_report_ms,
                elapsed_ms = started.elapsed().as_millis(),
                "SoapySDR TX stopped"
            );
        }
        result
    }

    pub fn run(
        mut self,
        stream: &Stream,
        stop: watch::Receiver<bool>,
        ready: oneshot::Sender<()>,
    ) -> Result<()> {
        let api = self.api;
        self.activate("activate RX")?;
        if ready.send(()).is_err() {
            return Ok(());
        }
        let started = Instant::now();
        let mut status = RxStatus::default();
        let capacity = stream.pool.capacity_frames();
        tracing::info!(
            center_hz = self.center,
            sample_rate_hz = self.mode.sample_rate_hz,
            full_scale = self.mode.full_scale,
            block_frames = capacity,
            "SoapySDR RX active"
        );
        let position = super::capture(stream, stop, None, |bytes, info| {
            let mut flags = 0;
            let buffer = bytes.as_mut_ptr().cast();
            let read = unsafe {
                (api.SoapySDRDevice_readStream)(
                    self.device,
                    self.stream,
                    &buffer,
                    capacity,
                    &mut flags,
                    &mut info.time_ns,
                    50_000,
                )
            };
            if let Some(block_flags) = status.receive(read, flags).map_err(|source| {
                crate::Error::RadioStatus(api.status_error(read), Box::new(source))
            })? {
                info.flags = block_flags;
                info.frames = read as u64;
            }
            Ok(())
        })?;
        tracing::info!(
            frames = position,
            overflows = status.overflows,
            dropped = stream.channel.dropped(),
            elapsed_ms = started.elapsed().as_millis(),
            "SoapySDR RX stopped"
        );
        Ok(())
    }
}

#[derive(Default)]
struct RxStatus {
    stalled: Option<Instant>,
    gap: bool,
    overflows: usize,
}

impl RxStatus {
    fn receive(&mut self, read: c_int, flags: c_int) -> Result<Option<u32>> {
        if read <= 0 {
            match read {
                TIMEOUT | 0 => (),
                OVERFLOW => {
                    self.overflows += 1;
                    self.gap = true;
                }
                n => {
                    return Err(crate::Error::ReadStream(format!(
                        "SoapySDR readStream failed ({n})"
                    )));
                }
            }
            if self.stalled.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(2) {
                return Err(crate::Error::RxTimeout);
            }
            return Ok(None);
        }
        self.stalled = None;
        let mut result = if self.gap { SPORE_DISCONTINUITY } else { 0 };
        if flags & HAS_TIME != 0 {
            result |= SPORE_HAS_TIME_NS;
        }
        // END_ABRUPT marks the last valid buffer before a gap.
        self.gap = flags & END_ABRUPT != 0;
        self.overflows += usize::from(self.gap);
        Ok(Some(result))
    }
}

fn choose_rate(ranges: &[Range], modes: &[SporeMode], native: SporeMode) -> Result<f64> {
    let supported = |rate: &f64| {
        *rate > 0.
            && rate.is_finite()
            && ranges.iter().any(|r| {
                (r.min..=r.max).contains(rate)
                    && (r.step == 0. || ((rate - r.min) / r.step).fract() == 0.)
            })
    };
    let mut compatible_scale = false;
    for mode in modes {
        let rate = mode.sample_rate_hz;
        if !mode.accepts(&SporeMode {
            sample_rate_hz: rate,
            ..native
        }) {
            continue;
        }
        compatible_scale = true;
        if rate == 0. {
            if let Some(rate) = [8_000_000., 2_400_000.]
                .into_iter()
                .chain(ranges.iter().map(|r| r.min))
                .find(supported)
            {
                return Ok(rate);
            }
        } else if supported(&rate) {
            return Ok(rate);
        }
    }
    if !compatible_scale {
        return Err(crate::Error::FullScale(format!(
            "incompatible native CS8 full scale {}",
            native.full_scale
        )));
    }
    if ranges.is_empty() {
        return Err(crate::Error::NoRates);
    }
    let available = ranges
        .iter()
        .map(|r| {
            if r.min == r.max {
                format!("{} Hz", r.min)
            } else if r.step == 0. {
                format!("{}..{} Hz", r.min, r.max)
            } else {
                format!("{}..{} Hz (step {} Hz)", r.min, r.max, r.step)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    Err(crate::Error::UnavailableRate(format!(
        "no compatible sample rate, device offers {available}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rx_reports_gaps_once_without_inventing_a_timestamp_or_loss_count() {
        let mut rx = RxStatus::default();
        assert_eq!(rx.receive(OVERFLOW, 0).unwrap(), None);
        assert_eq!(rx.receive(TIMEOUT, 0).unwrap(), None);
        assert_eq!(rx.receive(32, 0).unwrap(), Some(SPORE_DISCONTINUITY));
        assert_eq!(
            rx.receive(12, HAS_TIME | END_ABRUPT).unwrap(),
            Some(SPORE_HAS_TIME_NS)
        );
        assert_eq!(rx.receive(32, 0).unwrap(), Some(SPORE_DISCONTINUITY));
        assert_eq!(rx.receive(32, 0).unwrap(), Some(0));
        assert_eq!(rx.overflows, 2);
        assert!(rx.receive(-2, 0).is_err());
        rx.stalled = Some(Instant::now() - Duration::from_secs(3));
        assert!(rx.receive(TIMEOUT, 0).is_err());
    }

    #[test]
    fn rx_uses_only_supported_steps_and_native_calibration() {
        let ranges = [Range {
            min: 1e6,
            max: 20e6,
            step: 1e6,
        }];
        let native = SporeMode {
            format: SPORE_FMT_CS8,
            channels: 1,
            sample_rate_hz: 0.,
            layout: SPORE_LAYOUT_INTERLEAVED,
            scale: SPORE_SCALE_EXACT,
            zero_code: 0.,
            full_scale: 128.,
        };
        let mode = |rate| SporeMode {
            sample_rate_hz: rate,
            ..native
        };
        let bad = SporeMode {
            full_scale: 127.,
            ..mode(8e6)
        };
        let err = choose_rate(&ranges, &[mode(192e3), mode(2.4e6), bad], native).unwrap_err();
        assert!(
            err.to_string()
                .contains("1000000..20000000 Hz (step 1000000 Hz)")
        );
        let err = choose_rate(&ranges, &[bad], native).unwrap_err();
        assert!(err.to_string().contains("full scale 128"));
        assert_eq!(
            choose_rate(&ranges, &[mode(2.4e6), bad, mode(12e6)], native).unwrap(),
            12e6
        );
        assert_eq!(choose_rate(&ranges, &[native], native).unwrap(), 8e6);
    }
}
