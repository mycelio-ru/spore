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
    pub async fn finish(&self, promise: JsPromise, ctx: &mut Context) -> JsResult<()> {
        let result = promise.into_js_future(ctx)?;
        tokio::pin!(result);
        let mut requests =
            ctx.remove_data::<tokio::sync::mpsc::Receiver<crate::metrics::callback::Request>>();
        let ctx = RefCell::new(ctx);
        let mut pending = FuturesUnordered::new();
        loop {
            self.ready.clone().run_jobs(&mut ctx.borrow_mut())?;
            for job in self.native.take() {
                pending.push(job.call(&ctx));
            }
            tokio::select! {
                result = &mut result => return result.map(|_| ()),
                Some(job) = pending.next(), if !pending.is_empty() => { job?; },
                Some(request) = async {match &mut requests {Some(rx)=>rx.recv().await,None=>std::future::pending().await}} => {
                    crate::bindings::collector::respond(request, &mut ctx.borrow_mut());
                }
                () = self.wake.notified() => {}
            }
        }
    }
}
