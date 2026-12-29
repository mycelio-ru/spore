#[cfg(test)]
mod class_delivery;
mod context;
pub(crate) use context::JsContextRegistry;
use context::{JsContext, JsContextBuilder};
mod exports;
pub(crate) mod fiber;
pub(crate) mod hooks;
mod http;
mod jobs;
mod loader;
#[cfg(test)]
mod tests;

use crate::Result;
#[cfg(test)]
use crate::instance::InstanceGroup;
use crate::{bindings, scheduler::ExitReason};
use boa_engine::{JsResult, Module};
use jobs::Jobs;
use std::path::Path;
use tokio::sync::watch;

pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, tokio::task::JoinError> {
    // Drop cancels queued work. Running calls own their data until they return.
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn_blocking(work);
    tasks.join_next().await.expect("one blocking operation")
}

pub(crate) struct Executor {
    env: JsContext,
    module: Module,
}

impl Executor {
    #[cfg(test)]
    pub async fn new(
        root: &Path,
        group: &InstanceGroup,
        stop: watch::Receiver<bool>,
        access: bindings::ChannelAccess,
        resources: bindings::Resources,
    ) -> Result<Self> {
        Self::for_module(
            root,
            &group.module,
            &group.js,
            &group.vars,
            stop,
            access,
            resources,
        )
        .await
    }

    pub(crate) async fn for_module(
        root: &Path,
        definition: &crate::module::Module,
        js: &crate::module::JsOptions,
        vars: &toml::Table,
        stop: watch::Receiver<bool>,
        access: bindings::ChannelAccess,
        resources: bindings::Resources,
    ) -> Result<Self> {
        let catalog = resources.shared.metrics.clone();
        let metrics = catalog.modules.get(&definition.name);
        let contexts = metrics.and_then(|m| m.contexts.as_ref());
        let run = contexts.map(|m| m.start());
        let creation = contexts.map(|m| m.creation.start_timer());
        let root = root.join(".");
        let root = loader::blocking(move || root.canonicalize())
            .await
            .map_err(|source| crate::Error::ModuleDirectory(Box::new(source)))?;
        let mut env = JsContextBuilder {
            registry: &resources.contexts,
            limits: js.limits,
            canonical_root: Some(&root),
            stop,
            execution: resources.execution.child(None),
        }
        .build()?;
        env.metrics = run;
        bindings::register(&mut env.ctx, vars, access, resources, js)
            .map_err(|e| e.into_erased(&mut env.ctx))?;
        drop(creation);
        let timer = metrics
            .and_then(|m| m.timing.as_ref())
            .map(|h| h.start_timer());
        let parsed = env.load_module(&definition.entrypoint).await;
        drop(timer);
        if let Some(counter) = metrics.and_then(|m| m.parse.as_ref()) {
            counter
                .with_label_values(&[if parsed.is_ok() { "ok" } else { "error" }])
                .inc();
        }
        parsed
    }

    pub(crate) fn install_tools(&mut self, calls: crate::tools::worker::Client) {
        self.env.ctx.insert_data(calls);
    }

    pub(crate) async fn call_json(
        self,
        handler: &str,
        args: &serde_json::Value,
        context: impl FnOnce(&mut boa_engine::Context) -> JsResult<Option<boa_engine::JsValue>>,
    ) -> Result<Option<serde_json::Value>> {
        let handler = handler.to_owned();
        self.env
            .execute_handler(
                None,
                |ctx| {
                    let mut values = vec![boa_engine::JsValue::from_json(args, ctx)?];
                    values.extend(context(ctx)?);
                    Ok(values)
                },
                async move |ex, args| {
                    let ctx = std::cell::RefCell::new(&mut ex.ctx);
                    let mut exports = exports::Exports::load(&self.module, &ex.jobs, &ctx).await?;
                    let result = exports.call(&handler, &args).await?;
                    let mut ctx = ctx.borrow_mut();
                    bindings::tree(&result, &mut ctx).map_err(|_| {
                        crate::errors::SporeError::new(
                            "ToolError",
                            "TOOL_INVALID_RESULT",
                            "tool",
                            "Tool result is not JSON",
                        )
                        .into_js(&mut ctx)
                    })
                },
            )
            .await
    }

    #[cfg(test)]
    pub fn run(self) -> impl Future<Output = Result<ExitReason>> {
        self.run_instance(None)
    }

    pub(crate) async fn run_worker(
        mut self,
        client: Option<crate::agents::requests::Client>,
        inbox: Option<crate::tools::Inbox>,
    ) -> Result<ExitReason> {
        if let Some(client) = client {
            self.env.ctx.insert_data(client);
        } else if inbox.is_none() && !bindings::needs_fiber(&self.env.ctx) {
            return self.run_instance(None).await;
        }
        let root = self
            .env
            .ctx
            .get_data::<bindings::Execution>()
            .expect("registered execution")
            .0
            .clone();
        fiber::run(root, self.run_instance(inbox)).await
    }

    async fn run_instance(self, inbox: Option<crate::tools::Inbox>) -> Result<ExitReason> {
        let result = self
            .env
            .execute(None, async move |ex| {
                let promise = self.module.load_link_evaluate(&mut ex.ctx);
                let ctx = std::cell::RefCell::new(&mut ex.ctx);
                jobs::JobSession::new(&ex.jobs, &ctx)
                    .drive(promise, inbox.map(|rx| (rx, self.module)))
                    .await
            })
            .await?;
        Ok(if result.is_some() {
            ExitReason::Completed
        } else {
            ExitReason::Stopped
        })
    }
}

pub(crate) async fn stopped(rx: Option<watch::Receiver<bool>>) {
    if let Some(mut rx) = rx
        && rx.wait_for(|v| *v).await.is_ok()
    {
        return;
    }
    std::future::pending::<()>().await;
}

impl JsContext {
    async fn execute_handler<A: 'static, T: 'static>(
        mut self,
        shutdown: Option<watch::Receiver<bool>>,
        prepare: impl FnOnce(&mut boa_engine::Context) -> JsResult<A>,
        action: impl AsyncFnOnce(&mut Self, A) -> JsResult<T> + 'static,
    ) -> Result<Option<T>> {
        let scope = self.execution_scope();
        let local = !fiber::active()
            && (self
                .ctx
                .get_data::<crate::agents::requests::Client>()
                .is_some()
                || self
                    .ctx
                    .get_data::<std::sync::Arc<crate::memory::Registry>>()
                    .is_some());
        if !local
            || scope.is_stopped()
            || shutdown
                .iter()
                .chain(self.ctx.get_data::<watch::Receiver<bool>>())
                .any(|rx| *rx.borrow())
        {
            return self
                .execute_in(scope, shutdown, async move |env| {
                    let args = prepare(&mut env.ctx)?;
                    action(env, args).await
                })
                .await;
        }
        // Only owned values can cross into the resumable JS stack. Preparation may
        // borrow the tool caller, including the callback that commits its start.
        let args = scope.enter(|| prepare(&mut self.ctx));
        fiber::run(
            scope.clone(),
            self.execute_in(scope, shutdown, async move |env| action(env, args?).await),
        )
        .await
    }

    fn execution_scope(&self) -> crate::execution::ExecutionContext {
        let execution = &self
            .ctx
            .get_data::<bindings::Execution>()
            .expect("registered execution")
            .0;
        let deadline = self
            .jobs
            .limits
            .execution_timeout
            .map(|t| tokio::time::Instant::now() + t)
            .filter(|at| execution.deadline().is_none_or(|parent| *at < parent));
        match deadline {
            Some(_) => execution.child(deadline),
            None => execution.clone(),
        }
    }

    async fn execute<T>(
        self,
        shutdown: Option<watch::Receiver<bool>>,
        action: impl AsyncFnOnce(&mut Self) -> JsResult<T>,
    ) -> Result<Option<T>> {
        let scope = self.execution_scope();
        self.execute_in(scope, shutdown, action).await
    }

    async fn execute_in<T>(
        mut self,
        scope: crate::execution::ExecutionContext,
        shutdown: Option<watch::Receiver<bool>>,
        action: impl AsyncFnOnce(&mut Self) -> JsResult<T>,
    ) -> Result<Option<T>> {
        let stop = self.ctx.get_data::<watch::Receiver<bool>>().cloned();
        let execution = self
            .ctx
            .get_data::<bindings::Execution>()
            .expect("registered execution")
            .0
            .clone();
        let deadline = scope
            .deadline()
            .filter(|at| Some(*at) != execution.deadline());
        use crate::execution::Stop;
        let outcome = tokio::select! {
            biased;
            () = stopped(stop.clone()) => Err(Stop::Cancelled),
            () = stopped(shutdown.clone()) => Err(Stop::Cancelled),
            result = scope.run(action(&mut self)) => result,
        };
        // A synchronous call can return after the deadline without yielding to the timer.
        let local_timeout = deadline.is_some_and(|at| at <= tokio::time::Instant::now());
        let limit = match outcome {
            Err(Stop::Deadline) | Ok(_) if local_timeout => Some(crate::errors::SporeError::new(
                "TimeoutError",
                "JS_EXECUTION_TIMEOUT",
                "js",
                "JS execution deadline exceeded",
            )),
            Ok(_) => self.jobs.exceeded().map(|code| {
                crate::errors::SporeError::new("SporeError", code, "js", "JS job limit exceeded")
            }),
            _ => None,
        };
        // A suspended native call can observe cancellation and finish in the same poll.
        let outcome = outcome
            .ok()
            .filter(|_| !scope.is_stopped() && !stop.iter().chain(&shutdown).any(|s| *s.borrow()));
        execution.cancel();
        bindings::signal::release_ptt(&mut self.ctx);
        bindings::websocket::finish(&mut self.ctx);
        self.ctx.remove_data::<bindings::ChannelAccess>();
        self.ctx.remove_data::<bindings::collector::Owner>();
        if let Some(pending) = self.ctx.remove_data::<bindings::PendingMetrics>() {
            pending.finish(limit.is_none() && !matches!(outcome, Some(Err(_))));
        }
        bindings::audio::finish(&mut self.ctx).await;
        bindings::database::finish(&mut self.ctx).await;
        let abort = limit.is_some() || !matches!(outcome, Some(Ok(_)));
        let sessions = self
            .ctx
            .remove_data::<std::cell::RefCell<bindings::Sessions>>();
        let cleanup = match sessions {
            Some(sessions) => sessions.into_inner().finish(abort).await,
            None => Ok(()),
        };
        let result = if let Some(limit) = limit {
            Err(crate::Error::from(limit))
        } else {
            outcome.transpose().map_err(|error| {
                if bindings::http::is_input_error(&error) {
                    crate::Error::BadInput
                } else if let Some(original) = bindings::errors::original(&error) {
                    crate::Error::from(original)
                } else {
                    crate::Error::Js(error.into_erased(&mut self.ctx))
                }
            })
        };
        if let Some(run) = &mut self.metrics {
            run.result = match &result {
                Err(_) => "error",
                _ if cleanup.is_err() => "error",
                Ok(None) => "stopped",
                Ok(Some(_)) => "ok",
            };
        }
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
