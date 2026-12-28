//! Suspend synchronous native calls on the JS context’s owning thread.
use crate::execution::{ExecutionContext, Stop};
use corosensei::{Coroutine, CoroutineResult, Yielder};
use std::task::{Context, Poll, Waker};
use std::{
    cell::Cell,
    sync::{Arc, OnceLock, Weak},
};
use tokio::sync::watch;

// A normal Pending has already left the execution scope. A synchronous wait
// is still inside that scope and must re-enter it before resuming the stack.
type Pause = Yielder<Waker, Option<ExecutionContext>>;
tokio::task_local! {
    static TURN: Weak<Turn>;
    static ACTIVE: Active;
}

#[derive(Default)]
struct Active {
    wait: Cell<Option<(*const Pause, Waker)>>,
    yielding: Cell<bool>,
}

// A scheduling yield between ready JS jobs must not release submitted agent tasks.
pub(super) async fn drain_jobs<T>(jobs: impl Future<Output = T>) -> T {
    let mut jobs = std::pin::pin!(jobs);
    std::future::poll_fn(|cx| {
        let poll = jobs.as_mut().poll(cx);
        if poll.is_pending() {
            let _ = ACTIVE.try_with(|active| active.yielding.set(true));
        }
        poll
    })
    .await
}

// Registry round trips suspend the stack but do not end the current JS turn.
#[derive(Default)]
pub(crate) struct Turn(OnceLock<Arc<tokio::sync::Notify>>);

impl Turn {
    pub fn current() -> Weak<Self> {
        TURN.try_with(Weak::clone).unwrap_or_default()
    }

    pub fn defer(wake: &Arc<tokio::sync::Notify>) -> Weak<Self> {
        let turn = Self::current();
        if let Some(active) = turn.upgrade() {
            active.0.get_or_init(|| wake.clone());
        }
        turn
    }

    pub async fn enter<T>(turn: Weak<Self>, work: impl Future<Output = T>) -> T {
        TURN.scope(turn, work).await
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(wake) = self.0.get() {
            wake.notify_one();
        }
    }
}

pub(crate) fn active() -> bool {
    ACTIVE.try_with(|_| ()).is_ok()
}

#[derive(Default)]
pub(crate) struct Batch(usize);

impl Batch {
    // Count visited items, including rejected filters and children of nested containers.
    pub(crate) fn step(&mut self, ctx: &boa_engine::Context) -> boa_engine::JsResult<()> {
        if self.0 == 64 {
            self.0 = 0;
            pause(ctx)?;
        }
        self.0 += 1;
        Ok(())
    }
}

pub(crate) fn pause(ctx: &boa_engine::Context) -> boa_engine::JsResult<()> {
    if active() {
        wait(ctx, tokio::task::yield_now()).map_err(interrupted)?;
    }
    Ok(())
}

fn interrupted(_: Stop) -> boa_engine::JsNativeError {
    boa_engine::JsNativeError::error().with_message("native operation interrupted")
}

pub(crate) fn blocking<T: Send + 'static>(
    ctx: &boa_engine::Context,
    work: impl FnOnce() -> T + Send + 'static,
) -> boa_engine::JsResult<T> {
    if !active() {
        return Ok(work());
    }
    wait(ctx, super::blocking(work))
        .map_err(interrupted)?
        .map_err(boa_engine::JsError::from_rust)
}

pub(crate) fn wait<T>(
    ctx: &boa_engine::Context,
    operation: impl Future<Output = T>,
) -> Result<T, Stop> {
    let (ptr, mut waker) = ACTIVE
        .try_with(|active| active.wait.take())
        .ok()
        .flatten()
        .ok_or(Stop::Cancelled)?;
    // SAFETY: only the current coroutine installs its borrowed Yielder. The
    // slot is scoped to one resume, empty while suspended, and inaccessible
    // from another thread. Neither Boa nor the operation receives the pointer.
    let y = unsafe { &*ptr };
    let owner = ExecutionContext::current();
    let mut shutdown = ctx.get_data::<watch::Receiver<bool>>().cloned();
    let mut work = std::pin::pin!(async {
        tokio::select! {
            biased;
            () = super::stopped(shutdown.take()) => Err(Stop::Cancelled),
            value = owner.run(operation) => value,
        }
    });
    loop {
        match work.as_mut().poll(&mut Context::from_waker(&waker)) {
            Poll::Ready(value) => {
                ACTIVE.with(|slot| slot.wait.set(Some((ptr, waker))));
                return value;
            }
            Poll::Pending => waker = y.suspend(Some(owner.clone())),
        }
    }
}

struct Fiber<T> {
    owner: ExecutionContext,
    stack: Coroutine<Waker, Option<ExecutionContext>, T>,
}

impl<T> Drop for Fiber<T> {
    fn drop(&mut self) {
        // Unwinding a suspended Tokio scope restores its previous task-local.
        // Contain that restoration just as we do for normal resumes.
        self.owner
            .enter(|| ACTIVE.sync_scope(Active::default(), || self.stack.force_unwind()));
    }
}

pub(super) async fn run<T: 'static>(
    root: ExecutionContext,
    work: impl Future<Output = T> + 'static,
) -> T {
    // corosensei limits the initial closure to 1024 bytes.
    let mut work = Box::pin(work);
    let stack = Coroutine::new(move |y: &Pause, mut waker: Waker| {
        loop {
            ACTIVE.with(|slot| slot.wait.set(Some((std::ptr::from_ref(y), waker.clone()))));
            let poll = work.as_mut().poll(&mut Context::from_waker(&waker));
            ACTIVE.with(|slot| slot.wait.take());
            match poll {
                Poll::Ready(result) => return result,
                Poll::Pending => waker = y.suspend(None),
            }
        }
    });
    let mut fiber = Fiber {
        owner: root.clone(),
        stack,
    };
    let mut turn = None;
    std::future::poll_fn(|cx| {
        let current = Arc::downgrade(turn.get_or_insert_with(|| Arc::new(Turn::default())));
        let (step, yielding) = fiber.owner.enter(|| {
            TURN.sync_scope(current, || {
                ACTIVE.sync_scope(Active::default(), || {
                    let step = fiber.stack.resume(cx.waker().clone());
                    (step, ACTIVE.with(|active| active.yielding.get()))
                })
            })
        });
        match step {
            CoroutineResult::Return(r) => Poll::Ready(r),
            CoroutineResult::Yield(scope) => {
                if scope.is_none() && !yielding {
                    turn = None;
                }
                fiber.owner = scope.unwrap_or_else(|| root.clone());
                Poll::Pending
            }
        }
    })
    .await
}
