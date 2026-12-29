mod control;
pub use control::SignalProcessor;
mod descriptor;
mod host;
mod stream;
pub use descriptor::{Descriptor, Port, Property, Value, frequency_hz};
pub use host::PortBinding;
pub use stream::{ReadId, Stream, StreamQueue};

use crate::Result;
use libloading::Library;
use signal_processor_abi::*;
use std::{
    collections::BTreeMap,
    ffi::{CString, c_char, c_void},
    mem::size_of,
    path::{Path, PathBuf},
    ptr::{self, NonNull},
    rc::Rc,
    sync::Arc,
};

// The table and descriptor are immutable until the last library owner drops.
unsafe impl Sync for Plugin {}
unsafe impl Send for Plugin {}
struct Plugin {
    api: SporeDspApi,
    descriptor: Descriptor,
    _library: Library,
}

impl Plugin {
    fn open(path: &Path) -> Result<Self> {
        // The operator selects a trusted native library. Its static ABI data must remain
        // readable until unload. An instance holds its Plugin through destroy().
        unsafe {
            let library = Library::new(path)?;
            let init = library
                .get::<unsafe extern "C" fn() -> *const SporeDspApi>(c"init")
                .map_err(|source| crate::Error::EntryPoint(Box::new(source)))?;
            let table = init();
            if !(!table.is_null() && table.cast::<u32>().is_aligned()) {
                return Err(crate::Error::InvalidTable);
            }
            // A foreign version may supply only this prefix, with weaker alignment.
            let prefix = table.cast::<u32>();
            let version = prefix.read();
            if version != SPORE_DSP_ABI_VERSION {
                return Err(crate::Error::Version(format!(
                    "unsupported DSP ABI {version}, expected {SPORE_DSP_ABI_VERSION}"
                )));
            }
            let size = prefix.add(1).read() as usize;
            if !(size >= size_of::<SporeDspApi>() && table.is_aligned()) {
                return Err(crate::Error::ApiSize(format!(
                    "invalid DSP API size or alignment ({size} bytes)"
                )));
            }
            let api = table.read();
            if !(api.create.is_some()
                && api.destroy.is_some()
                && api.start.is_some()
                && api.stop.is_some())
            {
                return Err(crate::Error::Lifecycle);
            };
            let descriptor = Descriptor::copy(api.descriptor)?;
            for (name, variable) in &descriptor.variables {
                if !(variable.flags & SPORE_READ_ONLY == 0 || api.get.is_some()) {
                    return Err(crate::Error::GetRequired(format!(
                        "variable '{name}' requires get"
                    )));
                }
                if !(variable.flags & SPORE_WRITE_ONLY == 0 || api.set.is_some()) {
                    return Err(crate::Error::SetRequired(format!(
                        "variable '{name}' requires set"
                    )));
                }
            }
            Ok(Self {
                api,
                descriptor,
                _library: library,
            })
        }
    }

    fn create(self: &Arc<Self>, id: &str, params: &toml::Table) -> Result<SignalProcessor> {
        let mut remaining: BTreeMap<_, _> = params.iter().map(|(k, v)| (k.as_str(), v)).collect();
        let mut values = Vec::new();
        for (name, spec) in &self.descriptor.params {
            let hz = spec.unit.as_deref() == Some("Hz") && spec.value_type == SPORE_I64;
            let key = if hz {
                name.strip_suffix("_hz").unwrap_or(name)
            } else {
                name
            };
            let value = match remaining.remove(key) {
                Some(raw) => {
                    if hz {
                        let n = raw
                            .as_str()
                            .and_then(frequency_hz)
                            .and_then(|n| i64::try_from(n).ok())
                            .ok_or_else(|| {
                                crate::Error::FrequencyParameter(format!(
                                    "invalid frequency parameter '{key}'"
                                ))
                            })?;
                        Value::Integer(n)
                    } else {
                        Value::from_toml(raw).map_err(|source| {
                            crate::Error::Parameter(format!("parameter '{key}'"), Box::new(source))
                        })?
                    }
                }
                None if spec.flags == SPORE_REQUIRED => {
                    return Err(crate::Error::ParameterRequired(format!(
                        "missing required parameter '{name}'"
                    )));
                }
                None => match &spec.default_value {
                    Some(default) => default.clone(),
                    None => continue,
                },
            };
            spec.check(&value).map_err(|source| {
                crate::Error::Parameter(format!("parameter '{name}'"), Box::new(source))
            })?;
            values.push((CString::new(name.as_str())?, value));
        }
        if let Some((name, _)) = remaining.first_key_value() {
            return Err(crate::Error::UnknownParameter(format!(
                "unknown startup parameter '{name}'"
            )));
        }
        SignalProcessor::new(id, self.clone(), values)
    }

    fn allocate(&self, values: &[(CString, Value)]) -> Result<NonNull<c_void>> {
        let raw: Vec<_> = values
            .iter()
            .map(|(name, value)| SporeParam {
                name: name.as_ptr(),
                value: value.raw(),
            })
            .collect();
        let mut instance = ptr::null_mut();
        let create = self.api.create.unwrap();
        call(|diag, cap| unsafe {
            create(
                if raw.is_empty() {
                    ptr::null()
                } else {
                    raw.as_ptr()
                },
                raw.len() as u32,
                &mut instance,
                diag,
                cap,
            )
        })
        .map_err(|source| crate::Error::Create(Box::new(source)))?;
        NonNull::new(instance).ok_or(crate::Error::NullInstance)
    }
}

fn call(invoke: impl FnOnce(*mut c_char, usize) -> SporeStatus) -> Result<()> {
    let mut buffer = [0u8; 1024];
    let status = invoke(buffer.as_mut_ptr().cast(), buffer.len());
    if status != SPORE_OK {
        let n = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
        return Err(crate::Error::Status(format!(
            "DSP status {status}: {}",
            String::from_utf8_lossy(&buffer[..n])
        )));
    }
    Ok(())
}

struct Native {
    id: String,
    plugin: Arc<Plugin>,
    params: Vec<(CString, Value)>,
    instance: Option<NonNull<c_void>>,
    running: Option<Rc<host::Running>>,
}

impl Native {
    pub fn descriptor(&self) -> &Descriptor {
        &self.plugin.descriptor
    }

    fn instance(&mut self) -> Result<NonNull<c_void>> {
        if let Some(instance) = self.instance {
            return Ok(instance);
        }
        let instance = self.plugin.allocate(&self.params).map_err(|source| {
            crate::Error::Processor(format!("signal-processor '{}'", self.id), Box::new(source))
        })?;
        self.instance = Some(instance);
        Ok(instance)
    }

    fn destroy(&mut self) {
        if let Some(instance) = self.instance.take() {
            unsafe { self.plugin.api.destroy.unwrap()(instance.as_ptr()) };
        }
    }

    pub fn start(&mut self, ports: BTreeMap<String, PortBinding>) -> Result<()> {
        if self.running.is_some() {
            return Ok(());
        }
        let running = host::Running::new(self.descriptor(), ports).map_err(|source| {
            crate::Error::Bindings(
                format!("signal-processor '{}' bindings", self.id),
                Box::new(source),
            )
        })?;
        let instance = self.instance()?;
        let result = call(|diag, cap| unsafe {
            self.plugin.api.start.unwrap()(
                instance.as_ptr(),
                &running.api,
                running.bindings.as_ptr(),
                running.bindings.len() as u32,
                diag,
                cap,
            )
        });
        if let Err(error) = result {
            running.cancel();
            self.destroy();
            return Err(error).map_err(|source| {
                crate::Error::Start(
                    format!("signal-processor '{}' start", self.id),
                    Box::new(source),
                )
            });
        }
        self.running = Some(running);
        Ok(())
    }

    /// Cancel host waits before joining native workers. Their existing tokens live through stop.
    pub fn stop(&mut self) -> Result<()> {
        if let Some(running) = self.running.take() {
            running.cancel();
            unsafe { self.plugin.api.stop.unwrap()(self.instance.unwrap().as_ptr()) };
            self.destroy();
            if let Some(diagnostic) = running.failure() {
                return Err(crate::Error::ProcessorFailure(format!(
                    "signal-processor '{}': {diagnostic}",
                    self.id
                )));
            }
        }
        Ok(())
    }

    pub fn get(&mut self, name: &str) -> Result<Value> {
        let result = (|| {
            let instance = self.instance()?;
            let spec = self
                .plugin
                .descriptor
                .variables
                .get(name)
                .ok_or(crate::Error::Variable)?;
            if spec.flags & SPORE_READ_ONLY == 0 {
                return Err(crate::Error::WriteOnly);
            }
            let key = CString::new(name)?;
            let mut raw = SporeValue {
                type_: 0,
                data: SporeScalar { integer: 0 },
            };
            call(|diag, cap| unsafe {
                self.plugin.api.get.unwrap()(instance.as_ptr(), key.as_ptr(), &mut raw, diag, cap)
            })?;
            let value = unsafe { Value::copy(&raw, spec.value_type)? };
            spec.check(&value)?;
            Ok(value)
        })();
        result.map_err(|source| {
            crate::Error::Get(
                format!("signal-processor '{}' get '{name}'", self.id),
                Box::new(source),
            )
        })
    }

    pub fn set(&mut self, name: &str, value: &Value) -> Result<()> {
        let result = (|| {
            let instance = self.instance()?;
            let spec = self
                .plugin
                .descriptor
                .variables
                .get(name)
                .ok_or(crate::Error::Variable)?;
            if spec.flags & SPORE_WRITE_ONLY == 0 {
                return Err(crate::Error::ReadOnly);
            }
            spec.check(value)?;
            let key = CString::new(name)?;
            call(|diag, cap| unsafe {
                self.plugin.api.set.unwrap()(
                    instance.as_ptr(),
                    key.as_ptr(),
                    &value.raw(),
                    diag,
                    cap,
                )
            })
        })();
        result.map_err(|source| {
            crate::Error::Set(
                format!("signal-processor '{}' set '{name}'", self.id),
                Box::new(source),
            )
        })
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        let _ = self.stop();
        self.destroy();
    }
}

pub struct SignalProcessorConfig {
    pub path: PathBuf,
    pub params: toml::Table,
}

pub fn load(
    config: &BTreeMap<String, SignalProcessorConfig>,
) -> Result<BTreeMap<String, SignalProcessor>> {
    let mut libraries = BTreeMap::<PathBuf, Arc<Plugin>>::new();
    let mut processors = BTreeMap::new();
    for (id, settings) in config {
        let processor = (|| -> Result<_> {
            let path = settings.path.canonicalize()?;
            let library = match libraries.entry(path) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let library = Arc::new(Plugin::open(entry.key())?);
                    entry.insert(library)
                }
            };
            library.create(id, &settings.params)
        })()
        .map_err(|source| {
            crate::Error::Plugin(
                format!("signal-processor '{id}' ({})", settings.path.display()),
                Box::new(source),
            )
        })?;
        processors.insert(id.clone(), processor);
    }
    Ok(processors)
}
