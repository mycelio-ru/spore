// Fixed probes only. Resource limits do not sandbox access to the host.
use super::{Duration, ExitReason, JsValue, NativeFunction, Result, fiber, js_string, script};
use crate::execution::{ExecutionContext, Stop};
use anyhow::{Context, ensure};
use rustix::process::{Resource, Rlimit, Signal, getrlimit, setrlimit};
use std::{os::unix::process::ExitStatusExt, process::Stdio};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    time::{Instant, timeout},
};

const PROBE: &str = "SPORE_TEST_JS_PROCESS_PROBE";
// Reserve address space without touching 128 MiB of physical memory.
const RESERVE: &str = "new ArrayBuffer(0, {maxByteLength: 128 * 1024 * 1024});";

fn limit(resource: Resource, soft: u64, hard: u64) -> Result<()> {
    setrlimit(
        resource,
        Rlimit {
            current: Some(soft),
            maximum: Some(hard),
        },
    )?;
    Ok(())
}

// Exercise the native fiber guard page, independent of Boa's JS recursion limit.
#[inline(never)]
fn consume_stack(pages: usize) {
    let page = std::hint::black_box([0_u8; 4096]);
    if pages > 0 {
        consume_stack(pages - 1);
    }
    std::hint::black_box(&page);
}

async fn unwind_suspended_fiber() -> Result<()> {
    struct StopOnDrop;
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            ExecutionContext::current().cancel();
        }
    }

    let caller = ExecutionContext::default();
    let owner = caller.child(None);
    let mut work = Box::pin(fiber::run(owner.clone(), async {
        let ctx = boa_engine::Context::default();
        let _stop = StopOnDrop;
        let _ = fiber::wait(&ctx, std::future::pending::<()>());
    }));
    caller
        .run(async {
            assert!(futures_util::poll!(&mut work).is_pending());
            assert!(!owner.is_stopped());
            drop(work);
            assert!(owner.is_stopped());
            assert!(caller.is_current());
            assert!(!fiber::active());
        })
        .await
        .unwrap();
    assert_eq!(
        fiber::run(caller, script("1 + 1").run()).await?,
        ExitReason::Completed
    );
    Ok(())
}

async fn child(probe: &str) -> Result<()> {
    limit(Resource::Core, 0, 0)?;
    if probe == "unwind" {
        return unwind_suspended_fiber().await;
    }
    if probe == "stack" {
        fiber::run(ExecutionContext::default(), async {
            eprintln!("running");
            consume_stack(8192);
        })
        .await;
        anyhow::bail!("native stack limit not reached")
    }
    if probe == "memory" {
        let status = std::fs::read_to_string("/proc/self/status")?;
        let kib = status
            .lines()
            .find_map(|line| line.strip_prefix("VmSize:"))
            .and_then(|value| value.split_whitespace().next())
            .context("missing VmSize")?
            .parse::<u64>()?;
        let bytes = kib * 1024 + 16 * 1024 * 1024;
        limit(Resource::As, bytes, bytes)?;
        let error = script(RESERVE).run().await.unwrap_err();
        ensure!(error.to_string().contains("RangeError"), "{error:#}");
        assert_eq!(
            script("new ArrayBuffer(1024);").run().await?,
            ExitReason::Completed
        );
        return Ok(());
    }

    let mut executor = script("started(); for (;;) {}");
    executor
        .env
        .ctx
        .register_global_builtin_callable(
            js_string!("started"),
            0,
            NativeFunction::from_fn_ptr(|_, _, _| {
                eprintln!("running");
                Ok(JsValue::undefined())
            }),
        )
        .unwrap();
    // Bound even an orphaned child if the parent is interrupted.
    let seconds = if probe == "cpu" { 1 } else { 5 };
    limit(Resource::Cpu, seconds, seconds + 1)?;
    executor.run().await?;
    anyhow::bail!("synchronous loop returned")
}

async fn run_probe(probe: &str) -> Result<()> {
    let mut worker = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
        ])
        .env(PROBE, probe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stderr = BufReader::new(worker.stderr.take().unwrap()).lines();
    if matches!(probe, "memory" | "unwind") {
        let status = worker.wait().await?;
        ensure!(
            status.success(),
            "{probe} probe {status}: {:?}",
            stderr.next_line().await?
        );
        return Ok(());
    }

    // Start the deadline only after entering the code under test.
    assert_eq!(stderr.next_line().await?.as_deref(), Some("running"));
    if probe == "stack" {
        assert_eq!(worker.wait().await?.signal(), Some(Signal::SEGV.as_raw()));
        return Ok(());
    }
    if probe == "cpu" {
        assert_eq!(worker.wait().await?.signal(), Some(Signal::XCPU.as_raw()));
        return Ok(());
    }

    let parent = ExecutionContext::default();
    if probe == "cancel" {
        let branch = parent.child(None);
        let (result, ()) = tokio::join!(branch.run(worker.wait()), async {
            tokio::task::yield_now().await;
            parent.cancel();
        });
        assert_eq!(result.unwrap_err(), Stop::Cancelled);
    } else {
        let deadline = Instant::now() + Duration::from_millis(100);
        let branch = parent.child(Some(deadline));
        assert_eq!(branch.run(worker.wait()).await.unwrap_err(), Stop::Deadline);
    }
    worker.kill().await?;
    assert_eq!(worker.wait().await?.signal(), Some(Signal::KILL.as_raw()));
    Ok(())
}

#[tokio::test]
async fn process_isolation() -> Result<()> {
    if let Ok(probe) = std::env::var(PROBE) {
        ensure!(
            std::env::args_os().any(|arg| arg == "--exact"),
            "expected child test"
        );
        return child(&probe).await;
    }
    let limits = || [getrlimit(Resource::As), getrlimit(Resource::Cpu)];
    let original = limits();
    for probe in ["unwind", "stack", "memory", "cpu", "deadline", "cancel"] {
        timeout(Duration::from_secs(10), run_probe(probe))
            .await
            .with_context(|| format!("{probe} probe stalled"))??;
        assert_eq!(limits(), original);
        assert_eq!(script(RESERVE).run().await?, ExitReason::Completed);
    }
    Ok(())
}
