use anyhow::{Context, Result, ensure};
use libloading::Library;
use ort::environment::Environment;
use std::{
    env,
    ffi::CStr,
    path::{Path, PathBuf},
    sync::Mutex,
};

static ENVIRONMENT: Mutex<Option<Environment>> = Mutex::new(None);

pub(super) fn init() -> Result<Environment> {
    let mut slot = ENVIRONMENT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(environment) = slot.as_ref() {
        return Ok(environment.clone());
    }
    let exe = env::current_exe()?;
    let dir = exe.parent().context("resolve executable directory")?;
    let path = library_path(dir);
    tracing::info!(path = %path.display(), "Loading ONNX Runtime");
    let environment = load(&path)
        .with_context(|| format!("load ONNX Runtime from {} (ORT_DYLIB_PATH)", path.display()))?;
    *slot = Some(environment.clone());
    Ok(environment)
}

/// Release the process-wide environment after the last model and worker have stopped.
/// ONNX Runtime allows a single environment per process, so this is the final inference call.
pub fn shutdown() {
    ENVIRONMENT.lock().unwrap_or_else(|e| e.into_inner()).take();
}

fn library_path(exe_dir: &Path) -> PathBuf {
    let path = if let Some(path) = env::var_os("ORT_DYLIB_PATH").filter(|p| !p.is_empty()) {
        PathBuf::from(path)
    } else if cfg!(target_os = "linux") {
        let bundled = exe_dir.join("onnxruntime/lib/libonnxruntime.so.1");
        if bundled.is_file() {
            return bundled;
        }
        PathBuf::from("libonnxruntime.so.1.23")
    } else {
        PathBuf::from(format!(
            "{}onnxruntime{}",
            env::consts::DLL_PREFIX,
            env::consts::DLL_SUFFIX
        ))
    };
    // Match ort's executable-relative lookup before the platform loader search.
    let adjacent = exe_dir.join(&path);
    if adjacent.exists() { adjacent } else { path }
}

fn load(path: &Path) -> Result<Environment> {
    // SAFETY: this is the native runtime selected by the operator. OrtGetApiBase
    // has a stable C ABI. Its version string and API tables live with the library.
    let library = unsafe { Library::new(path) }?;
    unsafe {
        let get_base = library
            .get::<unsafe extern "system" fn() -> *const ort::sys::OrtApiBase>(c"OrtGetApiBase")?;
        let base = get_base().as_ref().context("OrtGetApiBase returned null")?;
        let version = (base.GetVersionString)();
        ensure!(
            !version.is_null(),
            "ONNX Runtime returned a null version string"
        );
        let version = CStr::from_ptr(version).to_str()?;
        let minor = version
            .split('.')
            .nth(1)
            .and_then(|n| n.parse::<u32>().ok());
        ensure!(
            minor.is_some_and(|n| n >= ort::MINOR_VERSION)
                && !(base.GetApi)(ort::MINOR_VERSION).is_null(),
            "ONNX Runtime {version} is incompatible with C API {}",
            ort::MINOR_VERSION
        );
    }
    // The handle remains live until ort has acquired its own reference.
    Ok(ort::init_from(path)?.build()?)
}
