use runtime::scheduler::{ExitReason, Scheduler};
use server::config::{ConfigFile, Project};
use std::path::Path;
use std::time::{Duration, Instant};

fn config(restart: &str) -> Project {
    let source = format!(
        r#"
        [[module]]
        name = "worker"
        entrypoint = "worker.js"

        [[instance]]
        id = "idle"
        module = "worker"
        [[instance.scheduler]]
        min = 0
        max = 2

        [[instance]]
        id = "workers"
        module = "worker"
        [[instance.scheduler]]
        min = 2
        max = 4
        {restart}
    "#
    );
    toml::from_str::<ConfigFile>(&source)
        .unwrap()
        .resolve(Path::new("."))
        .unwrap()
}

#[test]
fn registering_a_module_does_not_schedule_a_launch() {
    let config = toml::from_str::<ConfigFile>("[[module]]\nname='worker'\nentrypoint='worker.js'")
        .unwrap()
        .resolve(Path::new("."))
        .unwrap();
    assert!(config.settings.modules.contains_key("worker"));
    assert!(config.settings.groups.is_empty());
    let now = Instant::now();
    let mut scheduler = Scheduler::new(config.settings.groups.values(), now);
    assert_eq!(scheduler.next_start(), None);
    assert!(scheduler.poll(now).is_empty());
}

#[test]
fn failed_runs_retry_once_at_the_deadline_with_independent_budgets() {
    let config = config("restart = { policy = 'on_failure', delay = '25ms', max_retries = 1 }");
    let start = Instant::now();
    let mut scheduler = Scheduler::new(config.settings.groups.values(), start);
    assert_eq!(scheduler.next_start(), Some(start));
    let [first, second] = scheduler.poll(start).try_into().unwrap();
    assert_eq!(first.group_id, "workers");
    assert_eq!(second.group_id, "workers");
    assert_eq!(scheduler.next_start(), None);

    scheduler.on_exit(first.id, ExitReason::Failed, start);
    let due = start + Duration::from_millis(25);
    scheduler.on_exit(
        first.id,
        ExitReason::Failed,
        start + Duration::from_millis(10),
    );
    assert_eq!(scheduler.next_start(), Some(due));
    assert!(scheduler.poll(due - Duration::from_millis(1)).is_empty());
    let [retry] = scheduler.poll(due).try_into().unwrap();
    assert_ne!(retry.id, first.id);
    assert_eq!(retry.group_id, first.group_id);
    scheduler.on_exit(first.id, ExitReason::Failed, due);
    assert!(scheduler.poll(due).is_empty());
    scheduler.on_exit(retry.id, ExitReason::Failed, due);
    assert_eq!(scheduler.next_start(), None);

    scheduler.on_exit(second.id, ExitReason::Failed, due);
    let second_due = due + Duration::from_millis(25);
    let [other_retry] = scheduler.poll(second_due).try_into().unwrap();
    assert_ne!(other_retry.id, second.id);
    scheduler.on_exit(other_retry.id, ExitReason::Completed, second_due);
    assert_eq!(scheduler.next_start(), None);
}

#[test]
fn restart_policy_and_zero_budget_control_eligibility() {
    let now = Instant::now();
    for (restart, reason, delay) in [
        ("", ExitReason::Failed, Some(1000)),
        ("", ExitReason::Completed, None),
        (
            "restart = { policy = 'always', delay = '0ms' }",
            ExitReason::Completed,
            Some(0),
        ),
        ("restart = { policy = 'never' }", ExitReason::Failed, None),
        (
            "restart = { policy = 'always', max_retries = 0 }",
            ExitReason::Failed,
            None,
        ),
    ] {
        let config = config(restart);
        let mut scheduler = Scheduler::new(config.settings.groups.values(), now);
        let starts = scheduler.poll(now);
        scheduler.on_exit(starts[0].id, reason, now);
        assert_eq!(
            scheduler.next_start(),
            delay.map(|ms| now + Duration::from_millis(ms))
        );
    }
}

#[test]
fn shutdown_stops_active_runs_once_and_cancels_pending_retries() {
    let now = Instant::now();
    let config = config("restart = { policy = 'always' }");
    let mut scheduler = Scheduler::new(config.settings.groups.values(), now);
    let [first, second] = scheduler.poll(now).try_into().unwrap();
    scheduler.on_exit(first.id, ExitReason::Failed, now);
    assert_eq!(scheduler.shutdown(), [second.id]);
    scheduler.on_exit(second.id, ExitReason::Failed, now);
    assert!(scheduler.shutdown().is_empty());
    assert_eq!(scheduler.next_start(), None);
    assert!(scheduler.poll(now + Duration::from_secs(60)).is_empty());
}

#[tokio::test]
async fn first_group_can_start_after_idle_startup() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("worker.js"),
        r#"
        await Channel.get("started").send(Message.builder().build());
    "#,
    )?;
    let config = toml::from_str::<ConfigFile>(
        r#"
        [[module]]
        name = "worker"
        entrypoint = "worker.js"
        [[channel]]
        id = "started"
        publish = true
        capacity = 1
    "#,
    )?
    .resolve(dir.path())?;
    let builder = server::Builder::new(config);
    let started = builder.runtime.channel("started").unwrap();
    let (stop, mut signal) = tokio::sync::watch::channel(false);
    let (controller, run) = builder
        .prepare(signal.clone())
        .await?
        .controlled(signal.clone());
    tokio::pin!(run);
    assert!(futures_util::poll!(&mut run).is_pending());
    let control = async {
        let err = controller.add_group("first", "unknown").await.unwrap_err();
        assert!(err.to_string().contains("unknown module"));
        assert!(started.try_recv().unwrap().is_none());
        controller.add_group("first", "worker").await?;
        assert!(started.wait_readable(&mut signal).await);
        assert!(started.try_recv().unwrap().is_some());
        assert!(controller.add_group("first", "worker").await.is_err());
        stop.send_replace(true);
        Ok::<_, anyhow::Error>(())
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::try_join!(async { run.await.map_err(anyhow::Error::from) }, control)
    })
    .await??;
    Ok(())
}
