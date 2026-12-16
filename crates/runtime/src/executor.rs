#[cfg(test)]
mod class_delivery;
mod jobs;
mod loader;
#[cfg(test)]
mod tests;

use crate::{bindings, instance::InstanceGroup, scheduler::ExitReason};
use anyhow::{Context as _, Result, anyhow};
use boa_engine::{Context, Module, Source};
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
        bindings::register(&mut ctx, &group.vars, stop, access, resources)
            .map_err(|e| e.into_erased(&mut ctx))?;
        let metrics = catalog.modules.get(&group.module.name);
        let timer = metrics
            .and_then(|m| m.timing.as_ref())
            .map(|h| h.start_timer());
        let parsed = (|| -> Result<_> {
            let path = group
                .module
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

    pub async fn run(mut self) -> Result<ExitReason> {
        let promise = self.module.load_link_evaluate(&mut self.ctx);
        let mut stop = self.ctx.get_data::<watch::Receiver<bool>>().cloned();
        let stopping = async {
            if let Some(rx) = &mut stop {
                if rx.wait_for(|stopped| *stopped).await.is_ok() {
                    return;
                }
            }
            std::future::pending::<()>().await;
        };
        let outcome = tokio::select! {
            biased;
            () = stopping => None,
            result = self.jobs.finish(promise, &mut self.ctx) => Some(result),
        };
        self.ctx.remove_data::<bindings::ChannelAccess>();
        self.ctx.remove_data::<bindings::collector::Owner>();
        if let Some(pending) = self.ctx.remove_data::<bindings::PendingMetrics>() {
            pending.finish(!matches!(outcome, Some(Err(_))));
        }
        bindings::database::finish(&mut self.ctx).await;
        let abort = !matches!(outcome, Some(Ok(())));
        let sessions = self
            .ctx
            .remove_data::<std::cell::RefCell<bindings::Sessions>>();
        let cleanup = match sessions {
            Some(sessions) => sessions.into_inner().finish(abort).await,
            None => Ok(()),
        };
        let reason = if outcome.is_some() {
            ExitReason::Completed
        } else {
            ExitReason::Stopped
        };
        if let Some(result) = outcome {
            result.map_err(|e| e.into_erased(&mut self.ctx))?;
        }
        cleanup?;
        Ok(reason)
    }
}
