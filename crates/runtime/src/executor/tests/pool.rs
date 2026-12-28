mod fairness;
mod registry;
use super::*;
use crate::{config::ConfigFile, execution::ExecutionContext};
use std::thread;

fn execution(ctx: &Context) -> &ExecutionContext {
    &ctx.get_data::<bindings::Execution>().unwrap().0
}

fn run(ex: Executor) -> impl Future<Output = Result<ExitReason>> {
    fiber::run(execution(&ex.env.ctx).clone(), ex.run())
}

async fn pair(revoke: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join("input"))?;
    std::fs::write(
        dir.path().join("reader.js"),
        r#"
        const saved = {owner: Access.current().executor.id};
        const canRead = () => Access.current().can("volume:input", "read");
        if (!canRead()) throw Error("missing read permission");
        let calls = 0;
        const task = {get status() { calls++; return read(); }};
        const value = task.status;
        if (value !== (canRead() ? 42 : undefined) || calls !== 1) throw Error("wrong result");
        await Promise.resolve();
        if (saved.owner !== Access.current().executor.id) throw Error("lost owner");
        done();
    "#,
    )?;
    std::fs::write(
        dir.path().join("peer.js"),
        r#"
        await Promise.resolve();
        if (Access.current().can("volume:input", "read")) throw Error("leaked read permission");
        reply();
    "#,
    )?;
    let config = toml::from_str::<ConfigFile>(
        r#"
        [access]
        mode="strict"
        [[volume]]
        id="input"
        path="input"
        [[module]]
        name="reader"
        entrypoint="reader.js"
        [[module]]
        name="peer"
        entrypoint="peer.js"
        [[instance]]
        id="a"
        module="reader"
        [[instance.access.volume]]
        id="input"
        actions=["read"]
        [[instance]]
        id="b"
        module="peer"
    "#,
    )?
    .resolve(dir.path())?;
    let resources = bindings::Resources::default();
    let (_stop, rx) = watch::channel(false);
    let build = |name: &str| {
        let group = &config.groups[name];
        let id = group.new_instance().id;
        let mut resources = resources.clone();
        resources.execution = ExecutionContext::root(config.access.instance(name, id));
        Executor::new(
            dir.path(),
            group,
            rx.clone(),
            bindings::ChannelAccess {
                id,
                channels: Default::default(),
            },
            resources,
        )
    };
    let mut a = build("a").await?;
    let mut b = build("b").await?;
    assert_ne!(
        execution(&a.env.ctx).access.subject,
        execution(&b.env.ctx).access.subject
    );
    let (tx, rx) = oneshot::channel::<i32>();
    let trace = Rc::new(RefCell::new(Vec::<&'static str>::new()));
    type Trace = Rc<RefCell<Vec<&'static str>>>;
    let thread_id = thread::current().id();
    a.env.ctx.insert_data(trace.clone());
    a.env.ctx.insert_data(rx);
    a.env
        .ctx
        .register_global_builtin_callable(
            js_string!("read"),
            0,
            NativeFunction::from_copy_closure(move |_, _, ctx| {
                assert_eq!(thread::current().id(), thread_id);
                let owner = ExecutionContext::current();
                assert_eq!(owner.access.subject, execution(ctx).access.subject);
                ctx.get_data::<Trace>().unwrap().borrow_mut().push("read");
                let rx = *ctx.remove_data::<oneshot::Receiver<i32>>().unwrap();
                let value = fiber::wait(ctx, rx).unwrap().unwrap();
                assert!(owner.is_current());
                assert_eq!(thread::current().id(), thread_id);
                // The caller can lose access while the DB read is in flight.
                let allowed = owner.access.enforce("volume", "input", "read");
                assert_eq!(allowed, !revoke);
                if allowed {
                    Ok(value.into())
                } else {
                    Ok(JsValue::undefined())
                }
            }),
        )
        .unwrap();
    a.env
        .ctx
        .register_global_builtin_callable(
            js_string!("done"),
            0,
            NativeFunction::from_fn_ptr(|_, _, ctx| {
                ctx.get_data::<Trace>().unwrap().borrow_mut().push("done");
                Ok(JsValue::undefined())
            }),
        )
        .unwrap();
    b.env.ctx.insert_data(tx);
    b.env.ctx.insert_data(trace.clone());
    b.env
        .ctx
        .register_global_builtin_callable(
            js_string!("reply"),
            0,
            NativeFunction::from_copy_closure(move |_, _, ctx| {
                assert_eq!(thread::current().id(), thread_id);
                assert_eq!(
                    ExecutionContext::current().access.subject,
                    execution(ctx).access.subject
                );
                boa_gc::force_collect();
                ctx.get_data::<Trace>().unwrap().borrow_mut().push("reply");
                ctx.remove_data::<oneshot::Sender<i32>>()
                    .unwrap()
                    .send(42)
                    .unwrap();
                Ok(JsValue::undefined())
            }),
        )
        .unwrap();
    let mut first = std::pin::pin!(run(a));
    poll_until(first.as_mut(), || !trace.borrow().is_empty()).await;
    assert_eq!(*trace.borrow(), ["read"]);
    if revoke {
        assert!(config.access.revoke("group:a", "volume:input", "read")?);
    }
    assert_eq!(run(b).await?, ExitReason::Completed);
    assert_eq!(first.await?, ExitReason::Completed);
    assert_eq!(*trace.borrow(), ["read", "reply", "done"]);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn synchronous_getter_releases_worker() -> Result<()> {
    const CHILD: &str = "SPORE_EXEC_POOL_TEST";
    if std::env::var_os(CHILD).is_some() {
        pair(false).await?;
        return pair(true).await;
    }
    // An in-process timeout could never fire if the only worker is blocked.
    let mut child = tokio::process::Command::new(std::env::current_exe()?)
        .args(["--exact", thread::current().name().unwrap(), "--nocapture"])
        .env(CHILD, "1")
        .kill_on_drop(true)
        .spawn()?;
    let status = tokio::time::timeout(Duration::from_secs(15), child.wait()).await??;
    anyhow::ensure!(status.success(), "EXEC_POOL child: {status}");
    Ok(())
}

fn track_calls(ex: &mut Executor) -> Rc<std::cell::Cell<usize>> {
    let marks = Rc::new(std::cell::Cell::new(0usize));
    ex.env.ctx.insert_data(marks.clone());
    ex.env
        .ctx
        .register_global_builtin_callable(
            js_string!("mark"),
            0,
            NativeFunction::from_fn_ptr(|_, _, ctx| {
                let marks = ctx.get_data::<Rc<std::cell::Cell<usize>>>().unwrap();
                marks.set(marks.get() + 1);
                Ok(JsValue::undefined())
            }),
        )
        .unwrap();
    marks
}

#[test]
fn image_and_tensor_operations_release_the_worker() -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()?
        .block_on(check_images())
}

async fn check_images() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = toml::from_str::<ConfigFile>(
        r#"
        [access]
        mode = "strict"
        [[model]]
        id = "vision"
        engine = "openai-chat"
        model = "test"
        base_url = "http://127.0.0.1:1/v1/"
        [[module]]
        name = "draw"
        entrypoint = "draw.js"
        [module.js]
        capabilities = ["canvas", "model"]
        [[instance]]
        id = "draw"
        module = "draw"
        [[instance.access.model]]
        id = "vision"
        actions = ["run"]
    "#,
    )?
    .resolve(dir.path())?;
    let group = &config.groups["draw"];
    let models = crate::models::load_models(&config.models, &Default::default())?;
    let setup = r#"
        const t = Tensor.fromTypedArray(new Uint8Array([0,1,2,3,4,5]), [1,1,2,3]);
        const frame = Image.fromTensor(t, {layout:"NHWC"});
        const planes = frame.toTensor({dtype:"uint8"});
        const c = Canvas.builder().setImage(frame).build();
        mark();
    "#;
    enum Outcome {
        Complete,
        Stop,
        Revoke,
    }
    use Outcome::*;
    for (operation, outcome) in [
        (
            r#"if (Image.decode(frame.encode("jpeg")).width !== 2) throw Error("JPEG");"#,
            Complete,
        ),
        (
            r#"try { Image.decode(new Uint8Array(0)); throw 0; } catch(e) { if (!(e instanceof Error)) throw e; }"#,
            Complete,
        ),
        (
            r#"if (frame.toTensor({width:4}).shape.join() !== "1,3,1,4") throw Error("resize");"#,
            Complete,
        ),
        (
            r#"if (frame.toLetterboxTensor(4,4).top !== 1) throw Error("padding");"#,
            Complete,
        ),
        (
            r#"const planar = Tensor.fromTypedArray(new Uint8Array([0,1,2,3,4,5]), [1,3,1,2]);
            const packed = Image.fromTensor(planar, {layout:"NCHW"});
            if (packed.toTensor({dtype:"uint8",layout:"NHWC"}).toTypedArray().join() !== "0,2,4,1,3,5") throw Error("packed");"#,
            Complete,
        ),
        (r#"frame.encode("jpeg");"#, Stop),
        (
            r#"if (planes.toTypedArray().join() !== "0,3,1,4,2,5") throw Error("order");"#,
            Complete,
        ),
        (
            r#"if (planes.reshape([6]).toTypedArray()[1] !== 3) throw Error("reshape");"#,
            Complete,
        ),
        (
            r#"if (Tensor.fromShape([3]).toTypedArray().join() !== "0,0,0") throw Error("zeros");"#,
            Complete,
        ),
        (
            r#"
            try { c.addRectangle(2,0,1,1); throw Error("bounds"); }
            catch(e) { if (!(e instanceof RangeError)) throw e; }
            c.addRectangle(0,0,1,1).addText(1,0,"a");
            c.addModifier(new Canvas.CropModifier(0,0,1,1));
            const painted = c.commit();
            if (painted.width !== 1 || painted.toTensor().toTypedArray()[0] !== 255 ||
                planes.toTypedArray()[0] !== 0) throw Error("canvas ownership");
        "#,
            Complete,
        ),
        (r#"c.addRectangle(0,0,1,1);"#, Stop),
        (
            r#"
            try {
                await Model.get("vision").chat([{role:"user", content:[{type:"image", data:frame}]}]);
                throw Error("sent after revocation");
            } catch (e) { if (!(e instanceof AccessDeniedError)) throw e; }
        "#,
            Revoke,
        ),
    ] {
        std::fs::write(
            dir.path().join("draw.js"),
            format!("{setup}{operation}mark();"),
        )?;
        let (shutdown, rx) = watch::channel(false);
        let id = group.new_instance().id;
        let mut resources = bindings::Resources::default();
        resources.execution = ExecutionContext::root(config.access.instance("draw", id));
        resources.shared.models = models.clone();
        let mut ex = Executor::new(
            dir.path(),
            group,
            rx,
            bindings::ChannelAccess {
                id,
                channels: Default::default(),
            },
            resources,
        )
        .await?;
        let marks = track_calls(&mut ex);
        let (release, held) = std::sync::mpsc::channel();
        let blocker =
            tokio::task::spawn_blocking(move || held.recv_timeout(Duration::from_secs(5)));
        let mut work = Box::pin(ex.run_worker(None, None));
        poll_until(work.as_mut(), || marks.get() > 0).await;
        assert_eq!(marks.get(), 1, "{operation}");
        boa_gc::force_collect();
        assert_eq!(
            script("await Promise.resolve()").run().await?,
            ExitReason::Completed
        );
        if matches!(outcome, Revoke) {
            assert!(config.access.revoke("group:draw", "model:vision", "run")?);
        }
        if matches!(outcome, Stop) {
            shutdown.send(true)?;
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(2), &mut work).await??,
                ExitReason::Stopped
            );
            assert_eq!(marks.get(), 1);
        }
        release.send(())?;
        blocker.await??;
        if !matches!(outcome, Stop) {
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(2), work).await??,
                ExitReason::Completed
            );
            assert_eq!(marks.get(), 2);
        }
    }
    Ok(())
}

#[test]
fn volume_find_releases_the_worker_and_rechecks_list_access() -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()?
        .block_on(check_volume_find())
}

async fn check_volume_find() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join("input"))?;
    for i in 0..130 {
        std::fs::write(dir.path().join(format!("input/{i}")), "")?;
    }
    for mode in ["success", "revoke", "filter", "stop"] {
        std::fs::write(
            dir.path().join("reader.js"),
            format!(
                r#"
        const volume = Volume.get("input");
        const filter = f => {{ mark(); return f.path === "129"; }};
        mark();
        try {{
            const files = volume.find({{filter}});
            if ("{mode}" !== "success" || !Array.isArray(files) ||
                files.length !== 1 || files[0].path !== "129") throw Error("wrong files");
            const sentinel = new Error("filter");
            try {{
                volume.find({{filter: () => {{ throw sentinel; }}}});
                throw Error("missing filter exception");
            }} catch (e) {{ if (e !== sentinel) throw e; }}
        }} catch(e) {{
            if (!(e instanceof AccessDeniedError) || "{mode}" === "success") throw e;
        }}
    "#
            ),
        )?;
        let config = toml::from_str::<ConfigFile>(
            r#"
        [access]
        mode="strict"
        [[volume]]
        id="input"
        path="input"
        [[module]]
        name="reader"
        entrypoint="reader.js"
        [[instance]]
        id="a"
        module="reader"
        [[instance.access.volume]]
        id="input"
        actions=["list"]
    "#,
        )?
        .resolve(dir.path())?;
        let (shutdown, stop) = watch::channel(false);
        let prepared = crate::Runtime::new(config).prepare(stop.clone()).await?;
        let config = &prepared.runtime.config;
        let group = &config.groups["a"];
        let id = group.new_instance().id;
        let mut resources = prepared.resources;
        resources.execution = ExecutionContext::root(config.access.instance("a", id));
        let mut ex = Executor::new(
            dir.path(),
            group,
            stop,
            bindings::ChannelAccess {
                id,
                channels: Default::default(),
            },
            resources,
        )
        .await?;
        let marks = track_calls(&mut ex);
        // Reserve the only blocking thread before the JS call can enqueue its walk.
        let (release, wait) = std::sync::mpsc::channel();
        let blocker =
            tokio::task::spawn_blocking(move || wait.recv_timeout(Duration::from_secs(5)));
        let mut work = Box::pin(ex.run_worker(None, None));
        poll_until(work.as_mut(), || marks.get() > 0).await;
        assert_eq!(marks.get(), 1);
        assert_eq!(
            script("await Promise.resolve()").run().await?,
            ExitReason::Completed
        );
        if mode == "stop" {
            shutdown.send(true)?;
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(2), &mut work).await??,
                ExitReason::Stopped
            );
        }
        if mode == "revoke" {
            assert!(config.access.revoke("group:a", "volume:input", "list")?);
        }
        release.send(())?;
        blocker.await??;
        if mode == "filter" {
            poll_until(work.as_mut(), || marks.get() > 1).await;
            assert_eq!(marks.get(), 65);
            boa_gc::force_collect();
            assert!(config.access.revoke("group:a", "volume:input", "list")?);
        }
        if mode != "stop" {
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(2), work).await??,
                ExitReason::Completed
            );
        }
        assert_eq!(
            marks.get(),
            match mode {
                "success" => 131,
                "filter" => 65,
                _ => 1,
            }
        );
    }
    Ok(())
}

#[tokio::test]
async fn suspended_getter_cancellation_and_drop_restore_caller() {
    use crate::execution::Stop;
    let caller = ExecutionContext::default();
    for mode in [
        "cancel",
        "ready_then_cancel",
        "shutdown",
        "drop",
        "deadline",
    ] {
        let mut ex = script("hold();");
        let (stop, rx) = watch::channel(false);
        ex.env.ctx.insert_data(rx);
        let scope = ExecutionContext::default().child(
            (mode == "deadline").then(|| tokio::time::Instant::now() + Duration::from_millis(50)),
        );
        ex.env.ctx.insert_data(bindings::Execution(scope.clone()));
        let (send, wait) = oneshot::channel::<()>();
        let mut send = Some(send);
        ex.env.ctx.insert_data(wait);
        let entered = Rc::new(std::cell::Cell::new(false));
        ex.env.ctx.insert_data(entered.clone());
        let observed = Rc::new(std::cell::Cell::new(None::<Stop>));
        ex.env.ctx.insert_data(observed.clone());
        ex.env
            .ctx
            .register_global_builtin_callable(
                js_string!("hold"),
                0,
                NativeFunction::from_fn_ptr(|_, _, ctx| {
                    let wait = *ctx.remove_data::<oneshot::Receiver<()>>().unwrap();
                    ctx.get_data::<Rc<std::cell::Cell<bool>>>()
                        .unwrap()
                        .set(true);
                    let reason = fiber::wait(ctx, wait).unwrap_err();
                    ctx.get_data::<Rc<std::cell::Cell<Option<Stop>>>>()
                        .unwrap()
                        .set(Some(reason));
                    Ok(JsValue::undefined())
                }),
            )
            .unwrap();
        let jobs = Rc::downgrade(&ex.env.jobs);
        caller
            .run(async {
                let mut work = Box::pin(run(ex));
                poll_until(work.as_mut(), || entered.get()).await;
                assert!(caller.is_current());
                match mode {
                    "cancel" => scope.cancel(),
                    "ready_then_cancel" => {
                        send.take().unwrap().send(()).unwrap();
                        scope.cancel();
                    }
                    "shutdown" => stop.send(true).unwrap(),
                    "drop" => {
                        drop(work);
                        assert!(caller.is_current());
                        return;
                    }
                    "deadline" => {}
                    _ => unreachable!(),
                }
                let exit = tokio::time::timeout(Duration::from_secs(2), work)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(exit, ExitReason::Stopped, "{mode}");
                assert!(caller.is_current());
            })
            .await
            .unwrap();
        assert_eq!(
            observed.get(),
            match mode {
                "drop" => None,
                "deadline" => Some(Stop::Deadline),
                _ => Some(Stop::Cancelled),
            }
        );
        if let Some(send) = send {
            assert!(send.send(()).is_err());
        }
        boa_gc::force_collect();
        assert!(jobs.upgrade().is_none());
    }
}

#[tokio::test]
async fn early_and_stale_replies_stay_with_their_getter() -> Result<()> {
    type Reads = RefCell<std::collections::VecDeque<(ExecutionContext, oneshot::Receiver<i32>)>>;
    let mut ex = script(
        r#"
        const task = {get status() { return read(); }};
        if (task.status !== 1) throw Error("early reply");
        if (task.status !== undefined) throw Error("canceled read");
        if (task.status !== 3) throw Error("stale reply");
    "#,
    );
    let owner = execution(&ex.env.ctx).clone();
    let canceled = owner.child(None);
    let (early, first) = oneshot::channel();
    let (late, second) = oneshot::channel();
    let (current, third) = oneshot::channel();
    let reads = Rc::new(Reads::new(
        [
            (owner.child(None), first),
            (canceled.clone(), second),
            (owner.child(None), third),
        ]
        .into(),
    ));
    let ctx = &mut ex.env.ctx;
    ctx.insert_data(reads.clone());
    ctx.register_global_builtin_callable(
        js_string!("read"),
        0,
        NativeFunction::from_fn_ptr(|_, _, ctx| {
            let (scope, reply) = ctx
                .get_data::<Rc<Reads>>()
                .unwrap()
                .borrow_mut()
                .pop_front()
                .unwrap();
            let thread = thread::current().id();
            let value = fiber::wait(ctx, scope.run(reply)).unwrap();
            assert_eq!(thread, thread::current().id());
            assert!(execution(ctx).is_current());
            Ok(match value {
                Ok(value) => value.unwrap().into(),
                Err(crate::execution::Stop::Cancelled) => JsValue::undefined(),
                Err(reason) => panic!("unexpected stop: {reason:?}"),
            })
        }),
    )
    .unwrap();
    early.send(1).unwrap();
    let mut work = Box::pin(run(ex));
    poll_until(work.as_mut(), || reads.borrow().len() == 1).await;
    canceled.cancel();
    poll_until(work.as_mut(), || reads.borrow().is_empty()).await;
    assert_eq!(late.send(2), Err(2));
    assert!(futures_util::poll!(&mut work).is_pending());
    current.send(3).unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), work).await??,
        ExitReason::Completed
    );
    Ok(())
}

#[tokio::test]
async fn saved_binding_has_no_access_to_finished_stack() -> Result<()> {
    let mut ex = script("if (ready() !== true) throw Error();");
    ex.env
        .ctx
        .register_global_builtin_callable(
            js_string!("ready"),
            0,
            NativeFunction::from_fn_ptr(|_, _, ctx| {
                Ok(fiber::wait(ctx, std::future::ready(())).is_ok().into())
            }),
        )
        .unwrap();
    let saved = ex
        .env
        .ctx
        .eval(Source::from_bytes("ready"))
        .unwrap()
        .as_callable()
        .unwrap();
    assert_eq!(run(ex).await?, ExitReason::Completed);
    boa_gc::force_collect();
    let mut ctx = Context::default();
    assert_eq!(
        saved.call(&JsValue::undefined(), &[], &mut ctx).unwrap(),
        JsValue::from(false)
    );
    Ok(())
}

#[tokio::test]
async fn getter_after_await_uses_a_fresh_wait_and_propagates_js_error() {
    let mut ex = script(
        r#"
        const task = {get status() { return read(); }};
        if (task.status !== 1) throw Error("first");
        await Promise.resolve();
        if (task.status !== 2) throw Error("second");
        throw Error("after both reads");
    "#,
    );
    let calls = Rc::new(std::cell::Cell::new(0i32));
    ex.env.ctx.insert_data(calls.clone());
    ex.env
        .ctx
        .register_global_builtin_callable(
            js_string!("read"),
            0,
            NativeFunction::from_fn_ptr(|_, _, ctx| {
                let calls = ctx.get_data::<Rc<std::cell::Cell<i32>>>().unwrap();
                calls.set(calls.get() + 1);
                let owner = ExecutionContext::current();
                fiber::wait(ctx, tokio::task::yield_now()).unwrap();
                assert!(owner.is_current());
                Ok(calls.get().into())
            }),
        )
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), run(ex))
        .await
        .unwrap();
    let err = result.unwrap_err();
    assert!(err.to_string().contains("after both reads"), "{err:#}");
    assert_eq!(calls.get(), 2);
}

#[tokio::test]
async fn workers_exchange_messages_with_local_executors() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("caller.js"),
        r#"
        const msg = Message.builder().setField("value", Codec.marshal(42)).build();
        await Channel.get("request").send(msg);
        const reply = await Channel.get("response").recv();
        if (Codec.unmarshal(reply.getField("value")) !== 42) throw Error("wrong reply");
        "#,
    )?;
    std::fs::write(
        dir.path().join("peer.js"),
        r#"await Channel.get("response").send(await Channel.get("request").recv());"#,
    )?;
    let source = r#"
        [[module]]
        name = "caller"
        entrypoint = "caller.js"
        [[module]]
        name = "peer"
        entrypoint = "peer.js"
        [[instance]]
        id = "a"
        module = "caller"
        [[instance]]
        id = "b"
        module = "peer"
        [[channel]]
        id = "request"
        publish = true
        capacity = 0
        [[channel]]
        id = "response"
        publish = true
        capacity = 0
        "#;
    for count in [1, 2, 4] {
        let config = toml::from_str::<ConfigFile>(&format!(
            "[runtime]\ninstance_threads={count}\n{source}"
        ))?
        .resolve(dir.path())?;
        let (_stop, rx) = watch::channel(false);
        let runtime = crate::Runtime::new(config);
        tokio::time::timeout(Duration::from_secs(5), runtime.run(rx)).await??;
    }
    Ok(())
}
