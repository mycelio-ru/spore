use super::*;
use crate::executor::fiber;
use std::sync::Weak;

pub(crate) struct Suspended {
    stack: Weak<()>,
    context: Weak<()>,
    pending: oneshot::Sender<()>,
}

pub(super) fn install(
    ctx: &mut boa_engine::Context,
    tx: mpsc::UnboundedSender<Suspended>,
) -> JsResult<()> {
    ctx.insert_data(tx);
    ctx.insert_data(Arc::new(()));
    ctx.register_global_builtin_callable(
        js_string!("hold"),
        0,
        NativeFunction::from_fn_ptr(|_, _, ctx| {
            assert!(fiber::active());
            let stack = Arc::new(());
            let (pending, wait) = oneshot::channel();
            let tx = ctx.get_data::<mpsc::UnboundedSender<Suspended>>().unwrap();
            tx.send(Suspended {
                stack: Arc::downgrade(&stack),
                context: Arc::downgrade(ctx.get_data::<Arc<()>>().unwrap()),
                pending,
            })
            .unwrap();
            assert!(fiber::wait(ctx, wait).is_err());
            drop(stack);
            Ok(JsValue::undefined())
        }),
    )
}

fn memory(label: &str, count: usize, start: Instant) -> Result<bool> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let info = std::fs::read_to_string("/proc/meminfo")?;
    let read = |file: &str, key: &str| -> Result<usize> {
        let line = file
            .lines()
            .find(|line| line.starts_with(key))
            .context("missing proc field")?;
        Ok(line.split_whitespace().nth(1).unwrap().parse()?)
    };
    let rss = read(&status, "VmRSS:")?;
    let vm = read(&status, "VmSize:")?;
    let threads = read(&status, "Threads:")?;
    let available = read(&info, "MemAvailable:")?;
    let limit = rss >= 5 * 1024 * 1024 || available < 4 * 1024 * 1024;
    if limit || matches!(count, 0 | 100 | 1000 | 10000) {
        println!(
            "{label} n={count} rss_kib={rss} vm_kib={vm} threads={threads} available_kib={available} seconds={:.3}",
            start.elapsed().as_secs_f64()
        );
    }
    Ok(limit)
}

#[tokio::test]
#[ignore = "release capacity probe, run alone with at least 6 GiB free"]
async fn waiting_instances() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("hold.js"), "hold();")?;
    let config = toml::from_str::<ConfigFile>(
        r#"
        [runtime]
        instance_threads=4
        [[module]]
        name="hold"
        entrypoint="hold.js"
        [[instance]]
        id="workers"
        module="hold"
        [[instance.scheduler]]
        min=1
        max=10000
    "#,
    )?
    .resolve(dir.path())?;
    let runtime = Runtime::new(config);
    let (_shutdown, stop) = watch::channel(false);
    let mut prepared = runtime.prepare(stop).await?;
    let (tx, mut rx) = mpsc::unbounded_channel();
    prepared.resources.shared.probe = Some(Probe::Hold(tx));
    let group = &prepared.runtime.config.groups["workers"];
    let (mut pool, _) = Pool::start(&prepared.runtime, &prepared.resources)?;
    let total = Instant::now();
    for target in [10000, 100, 100] {
        let start = Instant::now();
        anyhow::ensure!(!memory("before", 0, start)?, "insufficient headroom");
        let (shutdown, stop) = watch::channel(false);
        let mut active = FuturesUnordered::new();
        let mut suspended = vec![];
        while suspended.len() < target {
            for _ in 0..100 {
                active.push(pool.run(
                    group,
                    InstanceId::next(),
                    ExecutionContext::default(),
                    stop.clone(),
                    None,
                    None,
                ));
            }
            for _ in 0..100 {
                tokio::select! {
                    result = active.next() => anyhow::bail!("unexpected exit: {result:?}"),
                    request = rx.recv() => suspended.push(request.unwrap()),
                }
            }
            assert_eq!(pool.routes.borrow().len(), suspended.len());
            if memory("waiting", suspended.len(), start)? {
                break;
            }
        }
        let check = |live: bool| {
            for item in &suspended {
                assert_eq!(item.stack.strong_count(), usize::from(live));
                assert_eq!(item.context.strong_count(), usize::from(live));
                assert_eq!(item.pending.is_closed(), !live);
            }
        };
        check(true);
        shutdown.send(true)?;
        while let Some(result) = active.next().await {
            assert_eq!(result?, ExitReason::Stopped);
        }
        check(false);
        assert!(pool.routes.borrow().is_empty());
        drop(suspended);
        memory("released", 0, start)?;
        if target == 10000 {
            // Let the idle workers run their local Boa collections before reusing them.
            tokio::time::sleep(Duration::from_secs(2)).await;
            memory("idle", 0, start)?;
        }
    }
    pool.join()?;
    memory("joined", 0, total)?;
    #[cfg(target_env = "gnu")]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        // SAFETY: glibc accepts any size_t padding. Only this isolated probe trims the heap.
        let released = unsafe { malloc_trim(0) };
        println!("malloc_trim={released}");
        memory("trimmed", 0, total)?;
    }
    Ok(())
}
