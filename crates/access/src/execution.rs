use crate::Access;
use crate::Error;
use futures_util::stream::{FuturesUnordered, StreamExt};
use std::sync::Arc;
use tokio::{sync::watch, time::Instant};

tokio::task_local! {
    static CURRENT: ExecutionContext;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stop {
    Cancelled,
    Deadline,
}

struct Branch {
    hook: Option<(&'static str, String, String)>,
    parent: Option<Arc<Branch>>,
    cancelled: watch::Sender<Option<Instant>>,
}

#[derive(Clone)]
pub struct ExecutionContext {
    pub access: Access,
    branch: Arc<Branch>,
    deadline: Option<Instant>,
}

impl ExecutionContext {
    pub fn root(access: Access) -> Self {
        Self {
            access,
            branch: Arc::new(Branch {
                hook: None,
                parent: None,
                cancelled: watch::channel(None).0,
            }),
            deadline: None,
        }
    }

    pub fn enter<T>(&self, f: impl FnOnce() -> T) -> T {
        CURRENT.sync_scope(self.clone(), f)
    }

    pub fn current() -> Self {
        CURRENT.get()
    }

    pub fn is_current(&self) -> bool {
        CURRENT
            .try_with(|ctx| Arc::ptr_eq(&ctx.branch, &self.branch))
            .unwrap_or(false)
    }

    pub fn child(&self, deadline: Option<Instant>) -> Self {
        self.branch(deadline, None)
    }

    pub fn hook(&self, point: &'static str, module: &str, handler: &str) -> crate::Result<Self> {
        const MAX_DEPTH: usize = 8;
        let key = (point, module.to_owned(), handler.to_owned());
        let parents = std::iter::successors(Some(&*self.branch), |b| b.parent.as_deref());
        for (depth, parent) in parents.filter_map(|b| b.hook.as_ref()).enumerate() {
            if parent == &key {
                return Err(Error::RecursiveHook(point, key.1, key.2));
            }
            if depth + 1 >= MAX_DEPTH {
                return Err(Error::HookDepth(MAX_DEPTH));
            }
        }
        Ok(self.branch(None, Some(key)))
    }

    fn branch(
        &self,
        deadline: Option<Instant>,
        hook: Option<(&'static str, String, String)>,
    ) -> Self {
        Self {
            access: self.access.clone(),
            branch: Arc::new(Branch {
                hook,
                parent: Some(self.branch.clone()),
                cancelled: watch::channel(None).0,
            }),
            deadline: self.deadline.into_iter().chain(deadline).min(),
        }
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub fn cancel(&self) {
        self.branch.cancelled.send_if_modified(|time| {
            if time.is_some() {
                return false;
            }
            *time = Some(Instant::now());
            true
        });
    }

    pub fn is_stopped(&self) -> bool {
        self.deadline.is_some_and(|at| Instant::now() >= at)
            || std::iter::successors(Some(&*self.branch), |b| b.parent.as_deref())
                .any(|b| b.cancelled.borrow().is_some())
    }

    async fn stopped(&self) -> Stop {
        // Subscribe only while waiting. Parents never retain finished children.
        let branches = || std::iter::successors(Some(&*self.branch), |b| b.parent.as_deref());
        let first = || branches().filter_map(|b| *b.cancelled.borrow()).min();
        let cause = |cancel| match (self.deadline, cancel) {
            (Some(at), Some(cancel)) if cancel < at => Stop::Cancelled,
            (Some(_), _) => Stop::Deadline,
            _ => Stop::Cancelled,
        };
        let cancelled = first();
        if cancelled.is_some() || self.deadline.is_some_and(|at| at <= Instant::now()) {
            return cause(cancelled);
        }
        let mut signals = branches()
            .map(|branch| async move {
                let mut rx = branch.cancelled.subscribe();
                let _ = rx.wait_for(Option::is_some).await;
            })
            .collect::<FuturesUnordered<_>>();
        let deadline = async {
            match self.deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = signals.next() => {},
            () = deadline => {},
        }
        cause(first())
    }

    pub async fn run<T>(&self, work: impl Future<Output = T>) -> Result<T, Stop> {
        tokio::select! {
            biased;
            reason = self.stopped() => Err(reason),
            value = CURRENT.scope(self.clone(), work) => Ok(value),
        }
    }
}

#[cfg(feature = "test-utils")]
impl Default for ExecutionContext {
    fn default() -> Self {
        Self::root(Default::default())
    }
}

#[cfg(test)]
mod tests;
