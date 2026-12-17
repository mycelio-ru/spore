use boa_engine::job::{Job, JobExecutor, NativeAsyncJob, SimpleJobExecutor};
use boa_engine::object::builtins::JsPromise;
use boa_engine::{Context, JsResult, JsValue};
use futures_util::stream::{FuturesUnordered, StreamExt};
use std::{cell::RefCell, rc::Rc};
use tokio::sync::{Notify, oneshot};

#[derive(Default)]
pub(super) struct Jobs {
    ready: Rc<SimpleJobExecutor>,
    native: RefCell<Vec<NativeAsyncJob>>,
    wake: Notify,
}

impl JobExecutor for Jobs {
    fn enqueue_job(self: Rc<Self>, job: Job, ctx: &mut Context) {
        match job {
            Job::AsyncJob(job) => self.native.borrow_mut().push(job),
            Job::TimeoutJob(job) => {
                let timer = tokio::time::sleep(job.timeout().into());
                let (cancel, cancelled) = oneshot::channel();
                job.cancellation_token().push_callback(move |_| {
                    let _ = cancel.send(());
                });
                self.native
                    .borrow_mut()
                    .push(NativeAsyncJob::new(async move |ctx| {
                        tokio::select! {
                            biased;
                            _ = cancelled => Ok(JsValue::undefined()),
                            () = timer => job.call(&mut ctx.borrow_mut()),
                        }
                    }));
            }
            other => self.ready.clone().enqueue_job(other, ctx),
        }
        self.wake.notify_one();
    }

    fn run_jobs(self: Rc<Self>, ctx: &mut Context) -> JsResult<()> {
        self.ready.clone().run_jobs(ctx)
    }
}

impl Jobs {
    pub async fn finish(&self, promise: JsPromise, ctx: &mut Context) -> JsResult<JsValue> {
        self.finish_then(promise, ctx, false, async |_| Ok(None))
            .await
    }

    pub async fn finish_then(
        &self,
        promise: JsPromise,
        ctx: &mut Context,
        yield_between_jobs: bool,
        after_load: impl AsyncFnOnce(&mut Context) -> JsResult<Option<JsPromise>>,
    ) -> JsResult<JsValue> {
        let mut after_load = Some(after_load);
        let mut result = promise.into_js_future(ctx)?;
        let mut requests =
            ctx.remove_data::<tokio::sync::mpsc::Receiver<crate::metrics::callback::Request>>();
        let ctx = RefCell::new(ctx);
        let mut pending = FuturesUnordered::new();
        loop {
            if yield_between_jobs {
                self.ready.clone().run_jobs_async(&ctx).await?;
            } else {
                self.ready.clone().run_jobs(&mut ctx.borrow_mut())?;
            }
            for job in self.native.take() {
                pending.push(job.call(&ctx));
            }
            tokio::select! {
                settled = &mut result => {
                    let value = settled?;
                    if let Some(after_load) = after_load.take() {
                        // This loop alone polls the native jobs which borrow this context.
                        let mut context = ctx.borrow_mut();
                        if let Some(promise) = after_load(&mut context).await? {
                            result = promise.into_js_future(&mut context)?;
                            continue;
                        }
                    }
                    return Ok(value);
                },
                Some(job) = pending.next(), if !pending.is_empty() => { job?; },
                Some(request) = async {match &mut requests {Some(rx)=>rx.recv().await,None=>std::future::pending().await}} => {
                    crate::bindings::collector::respond(request, &mut ctx.borrow_mut());
                }
                () = self.wake.notified() => {}
            }
        }
    }
}
