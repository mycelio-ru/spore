use boa_engine::module::{
    ImportAttribute, ModuleLoader, ModuleRequest, Referrer, resolve_module_specifier,
};
use boa_engine::{Context, JsError, JsNativeError, JsResult, Module, Source, js_string};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    io::{self, Read},
    path::{Path, PathBuf},
    rc::Rc,
};
use tokio::sync::Mutex;

pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    super::blocking(work).await.map_err(io::Error::other)?
}

pub(super) fn read(reader: impl Read, available: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take((available as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

type Key = (PathBuf, Box<[ImportAttribute]>);

pub(super) struct Loader {
    root: PathBuf,
    files: RefCell<HashMap<Key, Module>>,
    remaining: Cell<usize>,
    available: Cell<usize>,
    loading: Mutex<()>,
}

impl Loader {
    pub fn new(root: &Path, limits: crate::module::JsLimits) -> Self {
        Self {
            root: root.to_owned(),
            files: Default::default(),
            remaining: Cell::new(limits.max_imports.unwrap_or(usize::MAX)),
            available: Cell::new(limit(limits)),
            loading: Mutex::new(()),
        }
    }

    pub fn entry(&self, path: &Path, module: Module, size: usize) {
        self.files
            .borrow_mut()
            .insert((path.to_owned(), Box::default()), module);
        self.available.set(self.available.get() - size);
    }
}

pub(super) fn limit(limits: crate::module::JsLimits) -> usize {
    limits.max_source_size.map_or(usize::MAX, |size| size.get())
}

pub(super) fn parse(
    bytes: &[u8],
    available: usize,
    path: Option<&Path>,
    json: bool,
    ctx: &mut Context,
) -> JsResult<Module> {
    if bytes.len() > available {
        return Err(JsNativeError::range()
            .with_message("max_source_size exceeded")
            .into());
    }
    if json {
        let text = std::str::from_utf8(bytes).map_err(JsError::from_rust)?;
        Module::parse_json(js_string!(text), ctx)
    } else {
        Module::parse(Source::from_reader(bytes, path), None, ctx)
    }
}

impl ModuleLoader for Loader {
    async fn load_imported_module(
        self: Rc<Self>,
        referrer: Referrer,
        request: ModuleRequest,
        ctx: &RefCell<&mut Context>,
    ) -> JsResult<Module> {
        let mut path = resolve_module_specifier(
            Some(&self.root),
            request.specifier(),
            referrer.path(),
            &mut ctx.borrow_mut(),
        )?;
        let path = blocking(move || {
            if path.extension().is_none() && !path.is_file() {
                path.set_extension("js");
            }
            path.canonicalize()
        })
        .await
        .map_err(|e| {
            JsNativeError::typ().with_message(format!(
                "cannot resolve import {}: {e}",
                request.specifier().to_std_string_escaped()
            ))
        })?;
        if !path.starts_with(&self.root) {
            return Err(JsNativeError::typ()
                .with_message("import outside module_dir")
                .into());
        }
        // Concurrent import() calls share a cache and a single source budget.
        let _guard = self.loading.lock().await;
        let attrs = request.attributes();
        let key = (path.clone(), attrs.into());
        if let Some(module) = self.files.borrow().get(&key) {
            return Ok(module.clone());
        }
        if path.to_str().is_none() {
            return Err(JsNativeError::typ()
                .with_message("import path is not UTF-8")
                .into());
        }
        let next = self
            .remaining
            .get()
            .checked_sub(1)
            .ok_or_else(|| JsNativeError::range().with_message("max_imports exceeded"))?;
        let ty = attrs
            .iter()
            .find(|a| a.key() == &js_string!("type"))
            .map(|a| a.value());
        let json = ty.is_some_and(|value| value == &js_string!("json"));
        if ty.is_some() && !json {
            return Err(JsNativeError::typ()
                .with_message("unsupported module type")
                .into());
        }
        if path.extension().is_some_and(|ext| ext == "json") && !json {
            return Err(JsNativeError::typ()
                .with_message("JSON module requires type json")
                .into());
        }
        let available = self.available.get();
        let bytes = blocking(move || {
            // The canonical path may have been replaced while waiting for the cache or I/O.
            if path.canonicalize()? != path {
                return Err(io::Error::other("import path changed during load"));
            }
            read(std::fs::File::open(path)?, available)
        })
        .await
        .map_err(|e| {
            JsNativeError::typ()
                .with_message(format!("could not open file `{}`", key.0.display()))
                .with_cause(JsError::from_rust(e))
        })?;
        let module = parse(&bytes, available, Some(&key.0), json, &mut ctx.borrow_mut())?;
        self.files.borrow_mut().insert(key, module.clone());
        self.remaining.set(next);
        self.available.set(available - bytes.len());
        Ok(module)
    }
}
