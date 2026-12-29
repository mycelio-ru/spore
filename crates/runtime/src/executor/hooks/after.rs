use super::{Observers, Point, Resources, watch};
use crate::{bindings, execution::ExecutionContext};
use agent::hooks::Notice;
use std::path::Path;
use tokio::sync::mpsc;

pub(crate) async fn dispatch(
    observers: Observers,
    root: &Path,
    channels: &bindings::Registry,
    resources: &Resources,
    stop: &watch::Receiver<bool>,
) {
    observers
        .dispatch(async |notice| {
            let mut resources = resources.clone();
            resources.execution = ExecutionContext::current();
            run(notice, root, channels, resources, stop.clone()).await;
        })
        .await;
}

async fn run(
    notice: Notice,
    root: &Path,
    channels: &bindings::Registry,
    mut resources: Resources,
    stop: watch::Receiver<bool>,
) {
    // The runtime has already stopped accepting work when shutdown observers run.
    let cleanup = matches!(
        notice.hook.point,
        Point::BeforeDispose | Point::AfterDispose
    );
    let (_guard, stop) = if cleanup {
        let (tx, rx) = watch::channel(false);
        (Some(tx), rx)
    } else if *stop.borrow() {
        return;
    } else {
        (None, stop)
    };
    resources.execution.access = notice.access;
    if super::run(
        &notice.hook,
        root,
        channels,
        resources,
        stop.clone(),
        Some(&notice.event),
    )
    .await
    .is_err()
        && !*stop.borrow()
    {
        tracing::warn!(hook = %notice.event["id"], "observer failed");
    }
}

impl crate::Runtime {
    pub(crate) async fn dispatch_observers(
        &self,
        observers: Observers,
        resources: &Resources,
        stop: &watch::Receiver<bool>,
    ) {
        dispatch(
            observers,
            &self.config.module_dir,
            &self.published_channels,
            resources,
            stop,
        )
        .await;
    }

    pub(crate) async fn observe_calls(
        &self,
        mut notices: mpsc::Receiver<Notice>,
        resources: &Resources,
        stop: watch::Receiver<bool>,
    ) {
        while let Some(notice) = notices.recv().await {
            run(
                notice,
                &self.config.module_dir,
                &self.published_channels,
                resources.clone(),
                stop.clone(),
            )
            .await;
        }
    }
}
