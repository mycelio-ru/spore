use super::*;
use crate::{config::ConfigFile, error::SporeError};

async fn worker(code: &str, extra: &str) -> Result<Executor> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("main.js"), code)?;
    let config = toml::from_str::<ConfigFile>(&format!(
        r#"
        [[module]]
        name = "worker"
        entrypoint = "main.js"
        [module.js]
        capabilities = []
        [module.js.limits]
        execution_timeout = "1s"
        max_pending_operations = 2
        max_timers = 2
        max_imports = 2
        max_source_size = "1KB"
        [[instance]]
        id = "test"
        module = "worker"
        [instance.js.limits]
        {extra}
    "#
    ))?
    .resolve(dir.path())?;
    let group = &config.groups["test"];
    let mut ex = Executor::new(
        dir.path(),
        group,
        watch::channel(false).1,
        bindings::ChannelAccess {
            id: group.new_instance().id,
            channels: Default::default(),
        },
        Default::default(),
    )
    .await?;
    ex.env
        .ctx
        .register_global_builtin_callable(
            js_string!("pause"),
            0,
            NativeFunction::from_async_fn(async |_, _, _| {
                tokio::task::yield_now().await;
                Ok(JsValue::undefined())
            }),
        )
        .unwrap();
    Ok(ex)
}

#[tokio::test]
async fn rejects_invalid_or_looser_limits() {
    for limits in [
        "execution_timeout='0ms'",
        "execution_timeout='2s'",
        "execution_timeout='1001ms'",
        "max_timers=0",
        "max_pending_operations=3",
        "max_timers=3",
        "max_imports=3",
        "max_source_size=0",
        "max_source_size=1001",
        "max_source_size='1MB'",
        "max_source_size='18446744073709551615MB'",
        "max_source_size='0B'",
        "max_source_size='1XB'",
    ] {
        assert!(worker("", limits).await.is_err(), "{limits}");
    }
}

#[tokio::test]
async fn overflow_and_timeout_end_the_execution() -> Result<()> {
    for (script, limits, code) in [
        (
            "await new Promise(() => {});",
            "execution_timeout='20ms'",
            "JS_EXECUTION_TIMEOUT",
        ),
        (
            "await Promise.all([pause(), pause(), pause()]);",
            "",
            "JS_PENDING_LIMIT",
        ),
        (
            "await Promise.all([pause(), pause()]);",
            "max_pending_operations=1",
            "JS_PENDING_LIMIT",
        ),
        (
            "const a = new Int32Array(new SharedArrayBuffer(4)); Atomics.waitAsync(a,0,0,500); Atomics.waitAsync(a,0,0,500);",
            "max_timers=1",
            "JS_TIMER_LIMIT",
        ),
    ] {
        let ex = worker(script, limits).await?;
        let error = tokio::time::timeout(Duration::from_secs(2), ex.run())
            .await?
            .unwrap_err();
        let native = error.downcast_ref::<SporeError>().expect("native error");
        assert_eq!(native.code, code, "{script}");
    }
    Ok(())
}

#[tokio::test]
async fn slots_are_reusable_after_completion() -> Result<()> {
    let ex = worker(
        r#"
        const a = new Int32Array(new SharedArrayBuffer(4));
        for (let i=0; i<4; i++) {
            await pause();
            await Atomics.waitAsync(a,0,0,2).value;
        }
    "#,
        "max_timers=1\nmax_pending_operations=1",
    )
    .await?;
    assert_eq!(ex.run().await?, ExitReason::Completed);
    Ok(())
}

#[tokio::test]
async fn imports_count_cache_misses_across_static_and_dynamic_loads() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("a.js"), "export const n = 1;")?;
    std::fs::write(dir.path().join("b.js"), "export const n = 2;")?;
    let run = async |source: &str, max| {
        let options: crate::module::JsOptions =
            toml::from_str(&format!("[limits]\nmax_imports={max}"))?;
        let env = JsContextBuilder {
            registry: &Default::default(),
            limits: options.limits,
            canonical_root: Some(dir.path()),
            stop: watch::channel(false).1,
            execution: crate::execution::ExecutionContext::root(Default::default()),
        }
        .build()?;
        env.load_source(source.as_bytes(), Some(&dir.path().join("entry.js")))?
            .run()
            .await
    };
    let source = r#"
        import {n} from "./a";
        if ((await import("./a.js")).n !== n) throw Error("cached module lost");
        await import("./b.js");
    "#;
    let concurrent = r#"
        const [a, b] = await Promise.all([import("./a"), import("./a.js")]);
        if (a !== b || a.n !== 1) throw Error("duplicate module");
    "#;
    assert_eq!(run(concurrent, 1).await?, ExitReason::Completed);
    #[cfg(unix)]
    {
        let outside = tempfile::NamedTempFile::new()?;
        std::os::unix::fs::symlink(outside.path(), dir.path().join("escape.js"))?;
        let err = run(r#"import "./escape";"#, 1).await.unwrap_err();
        assert!(format!("{err:#}").contains("outside module_dir"), "{err:#}");
    }
    assert_eq!(run(source, 2).await?, ExitReason::Completed);
    for max in [0, 1] {
        let error = run(source, max).await.unwrap_err();
        assert!(format!("{error:#}").contains("max_imports"), "{error:#}");
    }
    Ok(())
}

#[tokio::test]
async fn timeout_releases_native_wait_and_rejects_late_result() -> Result<()> {
    let mut ex = worker(
        "await hold(); throw Error('late continuation');",
        "execution_timeout='50ms'",
    )
    .await?;
    let (release, wait) = oneshot::channel::<()>();
    ex.env.ctx.insert_data(wait);
    ex.env
        .ctx
        .register_global_builtin_callable(
            js_string!("hold"),
            0,
            NativeFunction::from_async_fn(async |_, _, ctx| {
                let wait = ctx
                    .borrow_mut()
                    .remove_data::<oneshot::Receiver<()>>()
                    .unwrap();
                assert!(
                    crate::execution::ExecutionContext::current()
                        .deadline()
                        .is_some()
                );
                wait.await.unwrap();
                Ok(JsValue::undefined())
            }),
        )
        .unwrap();
    let error = ex.run().await.unwrap_err();
    assert_eq!(
        error.downcast_ref::<SporeError>().unwrap().code,
        "JS_EXECUTION_TIMEOUT"
    );
    assert!(release.send(()).is_err());
    Ok(())
}

#[tokio::test]
async fn source_limit_counts_bytes_and_stops_before_parsing() -> Result<()> {
    worker("//я", "max_source_size='4B'").await?;
    for (source, extra) in [("//я", "max_source_size=3"), (&"x".repeat(1001)[..], "")] {
        let err = worker(source, extra).await.err().unwrap();
        assert!(err.to_string().contains("max_source_size"), "{err:#}");
    }
    let mut input = std::io::Cursor::new(b"broken syntax followed by a long tail");
    let options: crate::module::JsOptions = toml::from_str("[limits]\nmax_source_size=8")?;
    let env = JsContextBuilder {
        registry: &Default::default(),
        limits: options.limits,
        canonical_root: None,
        stop: watch::channel(false).1,
        execution: crate::execution::ExecutionContext::root(Default::default()),
    }
    .build()?;
    let err = env
        .load_source(
            &loader::read(&mut input, loader::limit(options.limits))?,
            None,
        )
        .err()
        .unwrap();
    assert!(err.to_string().contains("max_source_size"), "{err:#}");
    assert_eq!(input.position(), 9);
    Ok(())
}

#[tokio::test]
async fn source_budget_includes_cached_js_and_json_once() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let entry = r#"
        import {answer} from "./a";
        if ((await import("./a.js")).answer !== answer) throw Error("wrong JS");
        try { await import("./too-large.js"); throw Error("oversized import"); }
        catch (e) { if (!(e instanceof RangeError)) throw e; }
        try { await import("./data.json"); throw Error("missing JSON attribute"); }
        catch (e) { if (!(e instanceof TypeError)) throw e; }
        const [data, again] = await Promise.all([
            import("./data.json", {with:{type:"json"}}),
            import("././data.json", {with:{type:"json"}})
        ]);
        if (data !== again || data.default.answer !== answer) throw Error("wrong JSON");
    "#;
    let js = "export const answer = 42;";
    let json = r#"{"answer":42}"#;
    std::fs::write(dir.path().join("too-large.js"), " ".repeat(json.len() + 1))?;
    for (file, source) in [("entry.js", entry), ("a.js", js), ("data.json", json)] {
        std::fs::write(dir.path().join(file), source)?;
    }
    let run = async |bytes: usize| {
        let options: crate::module::JsOptions =
            toml::from_str(&format!("[limits]\nmax_imports=2\nmax_source_size={bytes}"))?;
        let env = JsContextBuilder {
            registry: &Default::default(),
            limits: options.limits,
            canonical_root: Some(dir.path()),
            stop: watch::channel(false).1,
            execution: crate::execution::ExecutionContext::root(Default::default()),
        }
        .build()?;
        env.load_module(&dir.path().join("entry.js"))
            .await?
            .run()
            .await
    };
    let total = entry.len() + js.len() + json.len();
    assert_eq!(run(total).await?, ExitReason::Completed);
    for bytes in [entry.len(), total - 1] {
        let err = run(bytes).await.unwrap_err();
        assert!(format!("{err:#}").contains("max_source_size"), "{err:#}");
    }
    Ok(())
}

#[tokio::test]
async fn boa_loop_limit_is_local_to_a_call_frame() -> Result<()> {
    for (calls, succeeds) in [("spin(30)", false), ("spin(10); spin(10); spin(10)", true)] {
        let code = format!("function spin(n) {{ while (n > 0) n--; }} {calls}");
        let mut ex = worker(&code, "").await?;
        ex.env.ctx.runtime_limits_mut().set_loop_iteration_limit(12);
        let result = ex.run().await;
        if succeeds {
            assert_eq!(result?, ExitReason::Completed);
        } else {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("RuntimeLimitError"), "{error}");
        }
    }
    Ok(())
}
