use super::{
    Executor, Jobs,
    loader::{self, Loader},
};
use crate::{bindings, execution::ExecutionContext};
use anyhow::{Context as _, Result, anyhow};
use boa_engine::{Context, module::IdleModuleLoader};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::Path,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct JsContextId(u64);

#[derive(Clone, Default)]
pub(crate) struct JsContextRegistry(Rc<RefCell<BTreeMap<JsContextId, ExecutionContext>>>);

struct Registration {
    id: JsContextId,
    registry: JsContextRegistry,
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(execution) = self.registry.0.borrow_mut().remove(&self.id) {
            execution.cancel();
        }
    }
}

pub(super) struct JsContextBuilder<'a> {
    pub registry: &'a JsContextRegistry,
    pub limits: crate::module::JsLimits,
    pub canonical_root: Option<&'a Path>,
    pub stop: watch::Receiver<bool>,
    pub execution: ExecutionContext,
}

pub(super) struct JsContext {
    pub ctx: Context,
    pub jobs: Rc<Jobs>,
    loader: Option<Rc<Loader>>,
    _registration: Registration,
    pub metrics: Option<crate::metrics::entities::ContextRun>,
}

impl JsContextBuilder<'_> {
    pub fn build(self) -> Result<JsContext> {
        let jobs = Rc::new(Jobs::new(self.limits));
        let builder = Context::builder().job_executor(jobs.clone());
        let (builder, loader) = match self.canonical_root {
            Some(root) => {
                let loader = Rc::new(Loader::new(root, self.limits));
                (builder.module_loader(loader.clone()), Some(loader))
            }
            None => (builder.module_loader(Rc::new(IdleModuleLoader)), None),
        };
        let mut ctx = builder.build().map_err(|e| anyhow!("{e}"))?;
        ctx.insert_data(self.stop);
        ctx.insert_data(bindings::Execution(self.execution.clone()));
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = JsContextId(
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .expect("exhausted JS context IDs"),
        );
        self.registry.0.borrow_mut().insert(id, self.execution);
        Ok(JsContext {
            ctx,
            jobs,
            loader,
            metrics: None,
            _registration: Registration {
                id,
                registry: self.registry.clone(),
            },
        })
    }
}

impl JsContext {
    pub async fn load_module(self, path: &Path) -> Result<Executor> {
        let path = path.to_owned();
        let available = loader::limit(self.jobs.limits);
        let (path, bytes) = loader::blocking(move || {
            let path = path.canonicalize()?;
            let bytes = loader::read(std::fs::File::open(&path)?, available)?;
            Ok((path, bytes))
        })
        .await
        .context("resolve entrypoint")?;
        self.load_source(&bytes, Some(&path))
    }

    pub fn load_source(mut self, bytes: &[u8], path: Option<&Path>) -> Result<Executor> {
        if let Some(depth) = self.jobs.limits.max_call_depth {
            self.ctx
                .runtime_limits_mut()
                .set_recursion_limit(depth.get());
        }
        let module = loader::parse(
            bytes,
            loader::limit(self.jobs.limits),
            path,
            false,
            &mut self.ctx,
        )
        .map_err(|e| e.into_erased(&mut self.ctx))?;
        if let (Some(loader), Some(path)) = (&self.loader, path) {
            loader.entry(path, module.clone(), bytes.len());
        }
        if let Some(run) = &mut self.metrics {
            run.result = "stopped";
        }
        Ok(Executor { env: self, module })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::ConfigFile, scheduler::ExitReason};

    #[tokio::test]
    async fn empty_context_stops_without_instance_and_denies_imports() -> Result<()> {
        let registry = JsContextRegistry::default();
        let (stop, rx) = watch::channel(false);
        let build = || {
            JsContextBuilder {
                registry: &registry,
                limits: Default::default(),
                canonical_root: None,
                stop: rx.clone(),
                execution: ExecutionContext::root(Default::default()),
            }
            .build()
        };
        let bad = build()?.load_source(b"export =".as_slice(), None);
        assert!(bad.is_err());
        assert!(registry.0.borrow().is_empty());
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("available.js");
        std::fs::write(&path, "export const x = 1;")?;
        for source in [
            format!("import '{}';", path.display()),
            format!("await import('{}');", path.display()),
        ] {
            let task = build()?.load_source(source.as_bytes(), None)?;
            assert!(task.run().await.is_err());
            assert!(registry.0.borrow().is_empty());
        }
        let source =
            b"if (typeof Instance !== 'undefined') throw Error(); await new Promise(() => {});";
        let task = build()?.load_source(source.as_slice(), None)?;
        let mut work = std::pin::pin!(task.run());
        assert!(futures_util::poll!(&mut work).is_pending());
        assert_eq!(registry.0.borrow().len(), 1);
        stop.send(true)?;
        assert_eq!(work.await?, ExitReason::Stopped);
        assert!(registry.0.borrow().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn module_and_imports_observe_only_their_own_capabilities() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("state.js"),
            r#"
            let count = 0;
            export function next() { return ++count; }
            export const channels = typeof Channel !== "undefined";
        "#,
        )?;
        std::fs::write(
            dir.path().join("main.js"),
            r#"
            import {next, channels} from "./state.js";
            const again = await import("./state.js");
            if (next() !== 1 || again.next() !== 2) throw Error("module cache");
            if (channels !== (typeof ChannelClosedError !== "undefined")) throw Error("channel errors");
            if (typeof Instance !== "undefined" || typeof Volume !== "undefined") throw Error("extra globals");
            if (channels) {
                if (typeof HttpClient !== "undefined") throw Error("unexpected client");
            } else if (typeof HttpClient !== "undefined") {
                if ("connectWebSocket" in HttpClient.prototype || typeof WebSocketSession !== "undefined")
                    throw Error("unexpected websocket");
            } else if (typeof Access !== "undefined" || typeof SporeError !== "undefined" ||
                       typeof Message !== "undefined" || typeof Bytes !== "undefined") throw Error("not empty");
            if (typeof Message !== "undefined") {
                const b = Bytes.copyFrom(new Uint8Array([7]));
                if (Message.builder().setField("b", b).build().getField("b").byteLength !== 1) throw Error();
            }
        "#,
        )?;
        let config = toml::from_str::<ConfigFile>(
            r#"
            [[module]]
            name = "worker"
            entrypoint = "main.js"
            [module.js]
            capabilities = ["channel", "http_client"]
            [[instance]]
            id = "a"
            module = "worker"
            [instance.js]
            capabilities = ["channel"]
            [[instance]]
            id = "b"
            module = "worker"
            [instance.js]
            capabilities = ["message", "http_client"]
            [[instance]]
            id = "c"
            module = "worker"
            [instance.js]
            capabilities = []
        "#,
        )?
        .resolve(dir.path())?;
        let resources = bindings::Resources::default();
        let mut tasks = vec![];
        for (name, group) in &config.groups {
            let mut task = Executor::new(
                dir.path(),
                group,
                watch::channel(false).1,
                bindings::ChannelAccess {
                    id: group.new_instance().id,
                    channels: Default::default(),
                },
                resources.clone(),
            )
            .await?;
            assert_eq!(
                task.env.ctx.get_data::<bindings::ChannelAccess>().is_some(),
                name == "a"
            );
            let globals = task.env.ctx.global_object();
            for (key, expected) in [
                ("Channel", name == "a"),
                ("HttpClient", name == "b"),
                ("Message", name != "c"),
                ("Bytes", name != "c"),
                ("Tensor", name != "c"),
                ("Image", name != "c"),
            ] {
                assert_eq!(
                    globals
                        .has_own_property(boa_engine::js_string!(key), &mut task.env.ctx)
                        .unwrap(),
                    expected,
                    "{name} {key}"
                );
            }
            tasks.push(task);
        }
        assert_eq!(resources.contexts.0.borrow().len(), 3);
        for task in tasks {
            assert_eq!(task.run().await?, ExitReason::Completed);
        }
        assert!(resources.contexts.0.borrow().is_empty());
        Ok(())
    }

    #[test]
    fn http_handlers_require_body_and_upgrade_types() {
        for (route, cap, missing) in [
            ("endpoint", "console", "bytes"),
            ("websocket", "bytes", "websocket"),
        ] {
            let config = format!(
                r#"
                [[module]]
                name = "worker"
                entrypoint = "main.js"
                [module.js]
                capabilities = ["{cap}"]
                [[http-server]]
                id = "server"
                module = "worker"
                listen = "127.0.0.1:0"
                [[http-server.{route}]]
                path = "/"
                handler = "run"
            "#
            );
            let error = toml::from_str::<ConfigFile>(&config)
                .unwrap()
                .resolve(Path::new("."))
                .err()
                .unwrap();
            assert!(
                format!("{error:#}").contains(&format!("capability {missing}")),
                "{error:#}"
            );
        }
    }

    #[test]
    fn rejects_unknown_and_excess_capabilities() {
        let config = r#"
            [[module]]
            name = "worker"
            entrypoint = "missing.js"
            [module.js]
            capabilities = ["message"]
            [[instance]]
            id = "reader"
            module = "worker"
            [instance.js]
            capabilities = ["channel"]
        "#;
        assert!(toml::from_str::<ConfigFile>(&config.replace("channel", "typo")).is_err());
        let err = toml::from_str::<ConfigFile>(config)
            .unwrap()
            .resolve(Path::new("."))
            .err()
            .unwrap();
        assert!(err.to_string().contains("exceeds module"));
    }
}
