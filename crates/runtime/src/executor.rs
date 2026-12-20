#[cfg(test)]
mod class_delivery;
mod http;
mod jobs;
mod loader;
#[cfg(test)]
mod tests;

use crate::{bindings, instance::InstanceGroup, scheduler::ExitReason};
use anyhow::{Context as _, Result, anyhow};
use boa_engine::{Context, JsResult, Module, Source};
use jobs::Jobs;
pub(crate) use loader::Loader;
use std::{path::Path, rc::Rc};
use tokio::sync::watch;

pub(crate) struct Executor {
    ctx: Context,
    jobs: Rc<Jobs>,
    module: Module,
}

impl Executor {
    pub fn new(
        root: &Path,
        group: &InstanceGroup,
        stop: watch::Receiver<bool>,
        access: bindings::ChannelAccess,
        resources: bindings::Resources,
    ) -> Result<Self> {
        Self::for_module(root, &group.module, &group.vars, stop, access, resources)
    }

    pub(crate) fn for_module(
        root: &Path,
        definition: &crate::module::Module,
        vars: &toml::Table,
        stop: watch::Receiver<bool>,
        access: bindings::ChannelAccess,
        resources: bindings::Resources,
    ) -> Result<Self> {
        let root = root
            .join(".")
            .canonicalize()
            .context("resolve module directory")?;
        let files = Rc::new(
            boa_engine::module::SimpleModuleLoader::new(&root).map_err(|e| anyhow!("{e}"))?,
        );
        let loader = Rc::new(Loader {
            root,
            files: files.clone(),
        });
        let jobs = Rc::new(Jobs::default());
        let mut ctx = Context::builder()
            .module_loader(loader)
            .job_executor(jobs.clone())
            .build()
            .map_err(|e| anyhow!("{e}"))?;
        let catalog = resources.metrics.clone();
        bindings::register(&mut ctx, vars, stop, access, resources)
            .map_err(|e| e.into_erased(&mut ctx))?;
        let metrics = catalog.modules.get(&definition.name);
        let timer = metrics
            .and_then(|m| m.timing.as_ref())
            .map(|h| h.start_timer());
        let parsed = (|| -> Result<_> {
            let path = definition
                .entrypoint
                .canonicalize()
                .context("resolve entrypoint")?;
            let module = Module::parse(Source::from_filepath(&path)?, None, &mut ctx)
                .map_err(|e| e.into_erased(&mut ctx))?;
            Ok((path, module))
        })();
        drop(timer);
        if let Some(counter) = metrics.and_then(|m| m.parse.as_ref()) {
            counter
                .with_label_values(&[if parsed.is_ok() { "ok" } else { "error" }])
                .inc();
        }
        let (path, module) = parsed?;
        files.insert(path, module.clone());
        Ok(Self { ctx, jobs, module })
    }

    pub async fn run(self) -> Result<ExitReason> {
        let result = self
            .execute(None, async |ex| {
                let promise = ex.module.load_link_evaluate(&mut ex.ctx);
                ex.jobs.finish(promise, &mut ex.ctx).await
            })
            .await?;
        Ok(if result.is_some() {
            ExitReason::Completed
        } else {
            ExitReason::Stopped
        })
    }

    async fn execute<T>(
        mut self,
        shutdown: Option<watch::Receiver<bool>>,
        action: impl AsyncFnOnce(&mut Self) -> JsResult<T>,
    ) -> Result<Option<T>> {
        let stop = self.ctx.get_data::<watch::Receiver<bool>>().cloned();
        async fn stopped(rx: Option<watch::Receiver<bool>>) {
            if let Some(mut rx) = rx
                && rx.wait_for(|v| *v).await.is_ok()
            {
                return;
            }
            std::future::pending::<()>().await;
        }
        let outcome = tokio::select! {
            biased;
            () = stopped(stop) => None,
            () = stopped(shutdown) => None,
            result = action(&mut self) => Some(result),
        };
        bindings::signal::release_ptt(&mut self.ctx);
        bindings::websocket::finish(&mut self.ctx);
        self.ctx.remove_data::<bindings::ChannelAccess>();
        self.ctx.remove_data::<bindings::collector::Owner>();
        if let Some(pending) = self.ctx.remove_data::<bindings::PendingMetrics>() {
            pending.finish(!matches!(outcome, Some(Err(_))));
        }
        bindings::audio::finish(&mut self.ctx).await;
        bindings::database::finish(&mut self.ctx).await;
        let abort = !matches!(outcome, Some(Ok(_)));
        let sessions = self
            .ctx
            .remove_data::<std::cell::RefCell<bindings::Sessions>>();
        let cleanup = match sessions {
            Some(sessions) => sessions.into_inner().finish(abort).await,
            None => Ok(()),
        };
        let result = outcome.transpose().map_err(|error| {
            if bindings::http::is_input_error(&error) {
                anyhow!(crate::http::BadInput)
            } else {
                anyhow!(error.into_erased(&mut self.ctx))
            }
        });
        let had_blocks = self.ctx.get_data::<bindings::HoldsStreamBlocks>().is_some();
        drop(self);
        if had_blocks {
            boa_gc::force_collect();
        }
        let result = result?;
        cleanup?;
        Ok(result)
    }
}
