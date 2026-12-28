use crate::module::JsLimits;
use boa_engine::job::{Job, JobExecutor, NativeAsyncJob, SimpleJobExecutor};
use boa_engine::object::builtins::JsPromise;
use boa_engine::{Context, JsResult, JsValue};
use futures_util::stream::{FuturesUnordered, StreamExt};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use tokio::sync::{Notify, oneshot};

#[derive(Default)]
pub(super) struct Jobs {
    ready: Rc<SimpleJobExecutor>,
    native: RefCell<Vec<(NativeAsyncJob, bool)>>,
    pub limits: JsLimits,
    operations: Cell<usize>,
    timers: Cell<usize>,
    exceeded: Cell<Option<&'static str>>,
    wake: Notify,
}

impl Jobs {
    pub fn new(limits: JsLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    fn enqueue(&self, job: NativeAsyncJob, timer: bool) {
        let (active, limit, code) = if timer {
            (&self.timers, self.limits.max_timers, "JS_TIMER_LIMIT")
        } else {
            (
                &self.operations,
                self.limits.max_pending_operations,
                "JS_PENDING_LIMIT",
            )
        };
        if limit.is_some_and(|max| active.get() >= max.get()) {
            // Boa's enqueue_job cannot return an error. Stop its drain and fail the session.
            self.exceeded.set(Some(code));
            self.ready
                .get_cancellation_token()
                .store(true, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        active.set(active.get() + 1);
        self.native.borrow_mut().push((job, timer));
    }

    pub fn exceeded(&self) -> Option<&'static str> {
        self.exceeded.get()
    }

    fn check(&self) -> JsResult<()> {
        if let Some(code) = self.exceeded() {
            return Err(boa_engine::JsNativeError::error().with_message(code).into());
        }
        Ok(())
    }
}

impl JobExecutor for Jobs {
    fn enqueue_job(self: Rc<Self>, job: Job, ctx: &mut Context) {
        if self.exceeded.get().is_some() {
            return;
        }
        match job {
            Job::AsyncJob(job) => self.enqueue(job, false),
            Job::TimeoutJob(job) => {
                let timer = tokio::time::sleep(job.timeout().into());
                let (cancel, cancelled) = oneshot::channel();
                job.cancellation_token().push_callback(move |_| {
                    let _ = cancel.send(());
                });
                self.enqueue(
                    NativeAsyncJob::new(async move |ctx| {
                        tokio::select! {
                            biased;
                            _ = cancelled => Ok(JsValue::undefined()),
                            () = timer => job.call(&mut ctx.borrow_mut()),
                        }
                    }),
                    true,
                );
            }
            other => self.ready.clone().enqueue_job(other, ctx),
        }
        self.wake.notify_one();
    }

    fn run_jobs(self: Rc<Self>, ctx: &mut Context) -> JsResult<()> {
        self.ready.clone().run_jobs(ctx)?;
        self.check()
    }
}

// The context cell outlives every native future. Only this driver polls them.
pub(super) struct JobSession<'a, 'ctx> {
    jobs: &'a Jobs,
    pub ctx: &'a RefCell<&'ctx mut Context>,
    pending: FuturesUnordered<boa_engine::job::BoxedFuture<'a>>,
    requests: Option<tokio::sync::mpsc::Receiver<crate::metrics::callback::Request>>,
    pool_waits: Option<tokio::sync::watch::Receiver<usize>>,
}

impl<'a, 'ctx> JobSession<'a, 'ctx> {
    pub fn new(jobs: &'a Jobs, ctx: &'a RefCell<&'ctx mut Context>) -> Self {
        let requests = ctx.borrow_mut().remove_data().map(|receiver| *receiver);
        let pool_waits = ctx
            .borrow()
            .get_data::<std::sync::Arc<crate::signal_graph::Signals>>()
            .and_then(|signals| signals.pool_waits());
        Self {
            jobs,
            ctx,
            pending: FuturesUnordered::new(),
            requests,
            pool_waits,
        }
    }

    pub async fn finish(&mut self, promise: JsPromise) -> JsResult<JsValue> {
        self.drive(promise, None).await
    }

    pub async fn drive(
        &mut self,
        promise: JsPromise,
        mut service: Option<(crate::tools::Inbox, boa_engine::Module)>,
    ) -> JsResult<JsValue> {
        let mut active = None;
        let Self {
            jobs,
            ctx,
            pending,
            requests,
            pool_waits,
        } = self;
        let ctx = *ctx;
        let mut result = promise.into_js_future(&mut ctx.borrow_mut())?;
        loop {
            super::fiber::drain_jobs(jobs.ready.clone().run_jobs_async(ctx)).await?;
            jobs.check()?;
            // Native pool allocations are invisible to Boa. Collect unreachable wrappers before sleeping.
            let holds_blocks = ctx
                .borrow()
                .get_data::<crate::bindings::HoldsStreamBlocks>()
                .is_some();
            if holds_blocks
                && pool_waits
                    .as_mut()
                    .is_some_and(|rx| *rx.borrow_and_update() != 0)
            {
                boa_gc::force_collect();
            }
            for (job, timer) in jobs.native.take() {
                let active = if timer {
                    &jobs.timers
                } else {
                    &jobs.operations
                };
                let future = job.call(ctx);
                pending.push(Box::pin(async move {
                    let result = future.await;
                    active.set(active.get() - 1);
                    result
                }));
            }
            tokio::select! {
                settled = &mut result => return settled,
                Some(ticket) = async { service.as_mut().unwrap().0.recv().await }, if service.is_some() && active.is_none() => {
                    let module = service.as_ref().unwrap().1.clone();
                    active = Some(Box::pin(ticket.execute(module, ctx)));
                }
                () = async { active.as_mut().unwrap().await }, if active.is_some() => {
                    active = None;
                },
                Some(job) = pending.next(), if !pending.is_empty() => { job?; },
                Some(request) = async {match requests.as_mut() {Some(rx)=>rx.recv().await,None=>std::future::pending().await}} => {
                    crate::bindings::collector::respond(request, &mut ctx.borrow_mut());
                    super::fiber::drain_jobs(tokio::task::yield_now()).await;
                }
                change = async { pool_waits.as_mut().unwrap().changed().await }, if holds_blocks && pool_waits.is_some() => {
                    if change.is_err() { *pool_waits = None; }
                }
                () = jobs.wake.notified() => {}
            }
        }
    }
}
