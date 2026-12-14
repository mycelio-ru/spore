#[cfg(test)]
mod class_delivery;
mod jobs;
mod loader;
#[cfg(test)]
mod tests;

use crate::{bindings, instance::InstanceGroup, models::ModelRegistry};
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
        volumes: bindings::Volumes,
        models: ModelRegistry,
        databases: crate::databases::Databases,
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
        bindings::register(
            &mut ctx,
            &group.vars,
            stop,
            access,
            volumes,
            models,
            databases,
        )
        .map_err(|e| e.into_erased(&mut ctx))?;
        let path = group
            .module
            .entrypoint
            .canonicalize()
            .context("resolve entrypoint")?;
        let module = Module::parse(Source::from_filepath(&path)?, None, &mut ctx)
            .map_err(|e| e.into_erased(&mut ctx))?;
        files.insert(path, module.clone());
        Ok(Self { ctx, jobs, module })
    }

    pub async fn run(mut self) -> Result<()> {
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
        bindings::database::finish(&mut self.ctx).await;
        let abort = !matches!(outcome, Some(Ok(())));
        let sessions = self
            .ctx
            .remove_data::<std::cell::RefCell<bindings::Sessions>>();
        let cleanup = match sessions {
            Some(sessions) => sessions.into_inner().finish(abort).await,
            None => Ok(()),
        };
        if let Some(result) = outcome {
            result.map_err(|e| e.into_erased(&mut self.ctx))?;
        }
        cleanup?;
        Ok(())
    }
}
