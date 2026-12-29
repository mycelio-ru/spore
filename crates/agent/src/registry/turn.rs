use std::sync::{Arc, OnceLock, Weak};
tokio::task_local! {
    static TURN: Weak<Turn>;
}

// Registry round trips suspend the stack but do not end the current JS turn.
#[derive(Default)]
pub struct Turn(OnceLock<Arc<tokio::sync::Notify>>);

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

    pub fn enter_sync<T>(turn: Weak<Self>, work: impl FnOnce() -> T) -> T {
        TURN.sync_scope(turn, work)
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
