use boa_engine::module::{
    ModuleLoader, ModuleRequest, Referrer, SimpleModuleLoader, resolve_module_specifier,
};
use boa_engine::{Context, JsNativeError, JsResult, Module, js_string};
use std::{cell::RefCell, path::PathBuf, rc::Rc};

pub(super) struct Loader {
    pub root: PathBuf,
    pub files: Rc<SimpleModuleLoader>,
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
        if path.extension().is_none() && !path.is_file() {
            path.set_extension("js");
        }
        let path = path.canonicalize().map_err(|e| {
            JsNativeError::typ()
                .with_message(format!("cannot resolve import {}: {e}", path.display()))
        })?;
        if !path.starts_with(&self.root) {
            return Err(JsNativeError::typ()
                .with_message("import outside module_dir")
                .into());
        }
        let path = path
            .to_str()
            .ok_or_else(|| JsNativeError::typ().with_message("import path is not UTF-8"))?;
        let request = ModuleRequest::new(js_string!(path), request.attributes().into());
        self.files
            .clone()
            .load_imported_module(referrer, request, ctx)
            .await
    }
}
