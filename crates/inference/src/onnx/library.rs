use anyhow::{Context, Result, ensure};
use libloading::Library;
use once_cell::sync::OnceCell;
use std::{
    env,
    ffi::CStr,
    path::{Path, PathBuf},
};

pub(super) fn init() -> Result<()> {
    static INITIALIZED: OnceCell<()> = OnceCell::new();
    INITIALIZED.get_or_try_init(|| {
        let exe = env::current_exe()?;
        let dir = exe.parent().context("resolve executable directory")?;
        let path = library_path(dir);
        tracing::info!(path = %path.display(), "Loading ONNX Runtime");
        load(&path)
            .with_context(|| format!("load ONNX Runtime from {} (ORT_DYLIB_PATH)", path.display()))
    })?;
    Ok(())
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

fn load(path: &Path) -> Result<()> {
    // ort rc.12 constructs loader errors via its own C API while holding its
    // initialization lock. Check the library before entering that lock.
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
    ort::init_from(path)?.commit();
    Ok(())
}
