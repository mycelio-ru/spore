mod execution;
#[cfg(target_os = "linux")]
mod isolation;
mod limits;
mod pool;
use super::*;
use boa_engine::{Context, JsValue, NativeFunction, Source, js_string};
use std::{cell::RefCell, rc::Rc, time::Duration};
use tokio::sync::oneshot;

// A ready batch of JS jobs can yield before the native operation starts.
async fn poll_until<F: Future>(mut work: std::pin::Pin<&mut F>, reached: impl Fn() -> bool) {
    tokio::time::timeout(
        Duration::from_secs(2),
        std::future::poll_fn(|cx| {
            assert!(work.as_mut().poll(cx).is_pending());
            if reached() {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        }),
    )
    .await
    .expect("execution did not reach the expected wait");
}

fn script(code: &str) -> Executor {
    let env = JsContextBuilder {
        registry: &Default::default(),
        limits: Default::default(),
        canonical_root: None,
        stop: watch::channel(false).1,
        execution: crate::execution::ExecutionContext::root(Default::default()),
    }
    .build()
    .unwrap();
    env.load_source(code.as_bytes(), None).unwrap()
}

#[tokio::test]
async fn rust_promise_resumes_its_owner_once_after_peer_runs() {
    type Trace = Rc<RefCell<Vec<&'static str>>>;
    let trace = Trace::default();
    let (release, wait) = oneshot::channel::<i32>();
    let mut reader =
        script("const saved = 17; if (await waitForPeer() !== saved) throw Error(); resumed();");
    reader.env.ctx.insert_data(trace.clone());
    reader.env.ctx.insert_data(wait);
    reader
        .env
        .ctx
        .register_global_builtin_callable(
            js_string!("waitForPeer"),
            0,
            NativeFunction::from_async_fn(async |_, _, ctx| {
                let wait = {
                    let mut ctx = ctx.borrow_mut();
                    ctx.get_data::<Trace>()
                        .unwrap()
                        .borrow_mut()
                        .push("waiting");
                    ctx.remove_data::<oneshot::Receiver<i32>>().unwrap()
                };
                Ok(wait.await.unwrap().into())
            }),
        )
        .unwrap();
    reader
        .env
        .ctx
        .register_global_builtin_callable(
            js_string!("resumed"),
            0,
            NativeFunction::from_fn_ptr(|_, _, ctx| {
                ctx.get_data::<Trace>()
                    .unwrap()
                    .borrow_mut()
                    .push("resumed");
                Ok(JsValue::undefined())
            }),
        )
        .unwrap();

    let mut peer = script("release();");
    peer.env.ctx.insert_data(trace.clone());
    peer.env.ctx.insert_data(release);
    peer.env
        .ctx
        .register_global_builtin_callable(
            js_string!("release"),
            0,
            NativeFunction::from_fn_ptr(|_, _, ctx| {
                ctx.get_data::<Trace>().unwrap().borrow_mut().push("peer");
                ctx.remove_data::<oneshot::Sender<i32>>()
                    .unwrap()
                    .send(17)
                    .unwrap();
                Ok(JsValue::undefined())
            }),
        )
        .unwrap();

    let reader = reader.run();
    tokio::pin!(reader);
    poll_until(reader.as_mut(), || !trace.borrow().is_empty()).await;
    assert_eq!(*trace.borrow(), ["waiting"]);
    peer.run().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), reader)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*trace.borrow(), ["waiting", "peer", "resumed"]);
}

#[test]
fn debugger_statement_continues_in_the_same_eval() {
    let result = Context::default()
        .eval(Source::from_bytes("let steps = 1; debugger; ++steps;"))
        .unwrap();
    assert_eq!(result, JsValue::from(2));
}

#[tokio::test]
async fn boa_timeout_wakes_a_pending_module() {
    let task = script(
        r#"
        const words = new Int32Array(new SharedArrayBuffer(4));
        if (await Atomics.waitAsync(words, 0, 0, 1).value !== "timed-out") throw Error();
    "#,
    );
    tokio::time::timeout(Duration::from_secs(2), task.run())
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn named_fields_survive_three_instances_without_copying() -> anyhow::Result<()> {
    use crate::Field;
    use crate::{
        bindings::{ChannelAccess, Registry},
        module::Module as AppModule,
    };
    use channel::{Buffer, Channel, Operation};
    use std::sync::Arc;
    let group = InstanceGroup {
        id: "worker".into(),
        js: Default::default(),
        module: Arc::new(AppModule {
            js: Default::default(),
            name: "worker".into(),
            entrypoint: Default::default(),
        }),
        vars: Default::default(),
        scale: Default::default(),
        restart: Default::default(),
    };
    let channels = Registry::new(
        ["input", "output"]
            .into_iter()
            .map(|name| {
                (
                    name.to_owned(),
                    crate::ChannelHandle::Message(crate::ChannelSender {
                        channel: Arc::new(Channel::new(Buffer::Block(1))),
                        pipe_source: false,
                        incoming: None,
                    }),
                )
            })
            .collect(),
    );
    let host = group.new_instance().id;
    let frame = Arc::new(image::Image::from_rgb8(1, 1, vec![1, 2, 3])?);
    let pixels = Arc::downgrade(&frame);
    assert!(matches!(
        channels["input"].message().unwrap().send(
            host,
            Arc::new(crate::Fields::from([(
                "frame".encode_utf16().collect(),
                crate::Field::Image(frame)
            )]))
        ),
        Operation::Ready(())
    ));
    let (_stop, signal) = watch::channel(false);
    let stages = [
        r#"const frame = (await Channel.get("input").recv()).getField("frame");
           const msg = Message.builder().setField("metadata", Codec.marshal({id: 7})).setField("frame", frame).build();
           await Channel.get("output").send(msg);"#,
        r#"const msg = Channel.get("input").tryRecv();
           if (msg.getField("frame").width !== 1) throw Error("missing frame");
           await Channel.get("output").send(msg);"#,
        r#"const msg = await Channel.get("input").recv();
           if (Codec.unmarshal(msg.getField("metadata")).id !== 7 || msg.getField("frame").height !== 1)
               throw Error("incomplete fields");"#,
    ];
    let mut metadata = None;
    for (i, code) in stages.iter().enumerate() {
        let mut executor = script(code);
        executor.env.ctx.insert_data(signal.clone());
        bindings::register(
            &mut executor.env.ctx,
            &group.vars,
            ChannelAccess {
                id: group.new_instance().id,
                channels: channels.clone(),
            },
            Default::default(),
            &Default::default(),
        )
        .map_err(|e| e.into_erased(&mut executor.env.ctx))?;
        tokio::time::timeout(Duration::from_secs(5), executor.run()).await??;
        boa_gc::force_collect();
        if i < 2 {
            let packet = channels["output"]
                .message()
                .unwrap()
                .channel
                .try_recv()
                .unwrap()
                .expect("stage output");
            let fields = &packet;
            let Some(Field::Image(image)) = fields.get(&"frame".encode_utf16().collect::<Vec<_>>())
            else {
                panic!("missing image")
            };
            let Some(Field::Bytes(bytes)) =
                fields.get(&"metadata".encode_utf16().collect::<Vec<_>>())
            else {
                panic!("missing bytes")
            };
            assert_eq!(Arc::as_ptr(image), pixels.as_ptr());
            let first = metadata.get_or_insert_with(|| Arc::downgrade(bytes));
            assert_eq!(first.as_ptr(), Arc::as_ptr(bytes));
            assert!(matches!(
                channels["input"].message().unwrap().send(host, packet),
                Operation::Ready(())
            ));
        }
    }
    assert!(metadata.unwrap().upgrade().is_none());
    assert!(pixels.upgrade().is_none());
    Ok(())
}

#[tokio::test]
async fn executors_share_sessions_by_model_id() -> Result<()> {
    use crate::{config::ConfigFile, models::load_models};

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/inference");
    let mut config = toml::from_str::<ConfigFile>(include_str!(
        "../../../../examples/project/inference/config.toml"
    ))?
    .resolve(&dir)?;
    config
        .models
        .insert("independent".into(), config.models["double_cpu"].clone());
    let registry = load_models(&config.models, &Default::default())?;
    let group = &config.groups["cpu"];
    let (_stop, signal) = watch::channel(false);
    let new_instance = || {
        Executor::new(
            &config.module_dir,
            group,
            signal.clone(),
            bindings::ChannelAccess {
                id: group.new_instance().id,
                channels: Default::default(),
            },
            bindings::Resources {
                shared: bindings::Shared {
                    models: registry.clone(),
                    metrics: config.metrics.clone(),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
    };
    let first = new_instance().await?;
    let second = new_instance().await?;
    let first_models = first
        .env
        .ctx
        .get_data::<crate::models::ModelRegistry>()
        .unwrap();
    let second_models = second
        .env
        .ctx
        .get_data::<crate::models::ModelRegistry>()
        .unwrap();
    assert!(std::sync::Arc::ptr_eq(first_models, second_models));
    assert_eq!(registry.len(), 2);
    assert!(std::sync::Arc::ptr_eq(
        &first_models["double_cpu"],
        &second_models["double_cpu"]
    ));
    assert!(!std::sync::Arc::ptr_eq(
        &first_models["double_cpu"],
        &first_models["independent"]
    ));
    Ok(())
}

mod model;

#[tokio::test]
async fn database_permissions_are_checked_before_io() -> Result<()> {
    let config = toml::from_str::<crate::config::ConfigFile>(
        r#"
        [access]
        mode = "strict"
        [[database]]
        id = "db"
        mode = "embedded"
        [[module]]
        name = "worker"
        entrypoint = "worker.js"
        [[instance]]
        id = "reader"
        module = "worker"
        [[instance.access.database]]
        id = "db"
        actions = ["read"]
    "#,
    )?
    .resolve(Path::new("."))?;
    let mut executor = script(
        r#"
        const db = Database.get("db");
        if (!Access.current().can("database:db", "read")) throw Error("read denied");
        for (const fn of [
            () => Database.connect("invalid"),
            () => Database.init().connect("invalid"),
            () => db.typed().query("SELECT * FROM item"),
            () => db.queryStats("SELECT * FROM item"),
            () => db.queryStream("SELECT * FROM item"),
            () => db.liveQuery("LIVE SELECT * FROM item"),
            () => db.api().get("/"),
            () => db.create("item").content({}),
            () => db.delete("item"),
            () => db.relate(),
            () => db.import(),
            () => db.beginTransaction(),
            () => db.forkSession(),
            () => db.signin({})
        ]) {
            try { await fn(); throw Error("expected denial"); }
            catch(e) { if (!(e instanceof AccessDeniedError)) throw Error(fn + ": " + e); }
        }
        try { await db.select(""); throw Error("missing target validation"); }
        catch(e) { if (!(e instanceof TypeError)) throw e; }
    "#,
    );
    let id = config.groups["reader"].new_instance().id;
    let (_stop, rx) = watch::channel(false);
    // An unconnected client makes every accidental DB call fail independently of a server.
    let db = std::sync::Arc::new(database::Database::init(Default::default()));
    executor.env.ctx.insert_data(rx);
    executor.env.ctx.insert_data(bindings::Execution(
        crate::execution::ExecutionContext::root(config.access.instance("reader", id)),
    ));
    bindings::register(
        &mut executor.env.ctx,
        &Default::default(),
        bindings::ChannelAccess {
            id,
            channels: Default::default(),
        },
        bindings::Resources {
            shared: bindings::Shared {
                databases: std::sync::Arc::new([("db".to_owned(), db)].into()),
                ..Default::default()
            },
            ..Default::default()
        },
        &Default::default(),
    )
    .map_err(|e| e.into_erased(&mut executor.env.ctx))?;
    tokio::time::timeout(Duration::from_secs(5), executor.run()).await??;
    Ok(())
}

#[tokio::test]
async fn native_error_roundtrip_ignores_modified_or_forged_js_fields() {
    use crate::error::SporeError;
    let mut ex = script(
        r#"
        try { await Promise.reject(failure); }
        catch (e) {
            if (!(e instanceof ModelError) || !(e.cause instanceof TimeoutError) ||
                e.cause.code !== "HTTP_TIMEOUT" || !e.retryable) throw Error("lost cause");
            e.retryable = false;
            e.code = "FORGED";
            e.cause = null;
            throw e;
        }
    "#,
    );
    bindings::errors::register(&mut ex.env.ctx, false).unwrap();
    let mut failure = SporeError::new("ModelError", "MODEL_TIMEOUT", "model", "timeout");
    failure.retryable = true;
    failure.cause = Some(Box::new(SporeError::new(
        "TimeoutError",
        "HTTP_TIMEOUT",
        "http",
        "timeout",
    )));
    let value = failure
        .into_js(&mut ex.env.ctx)
        .as_opaque()
        .unwrap()
        .clone();
    ex.env
        .ctx
        .register_global_property(
            js_string!("failure"),
            value,
            boa_engine::property::Attribute::empty(),
        )
        .unwrap();
    let error = ex.run().await.unwrap_err();
    let native = error.downcast_ref::<SporeError>().unwrap();
    assert_eq!(native.code, "MODEL_TIMEOUT");
    assert!(native.retryable);
    assert_eq!(native.cause.as_ref().unwrap().code, "HTTP_TIMEOUT");

    let mut fake = script(
        r#"
        const e = new ToolError("user error");
        e.retryable = true;
        e.code = "MODEL_TIMEOUT";
        throw e;
    "#,
    );
    bindings::errors::register(&mut fake.env.ctx, false).unwrap();
    assert!(!fake.run().await.unwrap_err().is::<SporeError>());
}

#[tokio::test]
async fn http_module_timeout_retains_native_error_code() {
    let mut ex = script("await new Promise(() => {});");
    bindings::errors::register(&mut ex.env.ctx, false).unwrap();
    let server = crate::config::http::HttpServer {
        id: "test".into(),
        listen: "127.0.0.1:0".parse().unwrap(),
        module: None,
        limits: spore_http::Limits {
            timeout: Duration::from_millis(10),
            ..Default::default()
        },
        routes: Default::default(),
        mounts: Default::default(),
    };
    let err = tokio::time::timeout(Duration::from_secs(2), ex.validate(&server))
        .await
        .unwrap()
        .unwrap_err();
    let error = err.downcast_ref::<crate::error::SporeError>().unwrap();
    assert_eq!(error.code, "HTTP_MODULE_TIMEOUT");
    assert!(!error.retryable);
}

#[tokio::test]
async fn exports_keep_state_after_errors_and_await_work_across_calls() -> Result<()> {
    let mut ex = script(
        r#"
        const initial = await Promise.resolve(10);
        let count = initial;
        let pending;
        export const value = 42;
        export function start(a, b) {
            if (arguments.length !== 2 || typeof handler !== "undefined" || typeof args !== "undefined")
                throw Error("arguments leaked");
            pending = readLater();
            return count += a + b;
        }
        export function fail() { count++; throw Error("sync"); }
        export async function reject() { await Promise.resolve(); count++; throw Error("async"); }
        export async function finish() { return count + await pending; }
    "#,
    );
    let (release, wait) = oneshot::channel::<i32>();
    ex.env.ctx.insert_data(wait);
    ex.env
        .ctx
        .register_global_builtin_callable(
            js_string!("readLater"),
            0,
            NativeFunction::from_async_fn(async |_, _, ctx| {
                let wait = ctx
                    .borrow_mut()
                    .remove_data::<oneshot::Receiver<i32>>()
                    .unwrap();
                Ok(wait.await.unwrap().into())
            }),
        )
        .unwrap();
    let run = ex.env.execute(None, async move |env| {
        let ctx = RefCell::new(&mut env.ctx);
        let mut exports = exports::Exports::load(&ex.module, &env.jobs, &ctx).await?;
        assert_eq!(
            exports.call("start", &[1.into(), 2.into()]).await?,
            JsValue::from(13)
        );
        for name in ["value", "missing", "fail", "reject"] {
            assert!(exports.call(name, &[]).await.is_err(), "{name}");
        }
        release.send(7).unwrap();
        let value = exports.call("finish", &[]).await?;
        assert_eq!(value, JsValue::from(22));
        Ok(())
    });
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), run).await??,
        Some(())
    );
    Ok(())
}

#[tokio::test]
async fn module_depth_limit_is_inherited_and_can_only_be_reduced() -> Result<()> {
    use crate::config::ConfigFile;
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("worker.js"),
        r#"
        function descend(n) { return n === 0 ? 1 : 1 + descend(n - 1); }
        descend(32);
    "#,
    )?;
    let source = r#"
        [[module]]
        name = "worker"
        entrypoint = "worker.js"
        [module.js]
        capabilities = []
        [module.js.limits]
        max_call_depth = 64
        [[instance]]
        id = "run"
        module = "worker"
    "#;
    let config = |extra: &str| -> Result<_> {
        toml::from_str::<ConfigFile>(&format!("{source}\n[instance.js.limits]\n{extra}"))?
            .resolve(dir.path())
    };
    for extra in ["max_call_depth=0", "max_call_depth=65", "memory='1MB'"] {
        assert!(config(extra).is_err(), "{extra}");
    }
    for (extra, expected) in [("", 64), ("max_call_depth=16", 16)] {
        let config = config(extra)?;
        let group = &config.groups["run"];
        let ex = Executor::new(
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
        assert_eq!(ex.env.ctx.runtime_limits().recursion_limit(), expected);
        let result = tokio::time::timeout(Duration::from_secs(2), ex.run()).await?;
        if expected == 64 {
            assert_eq!(result?, ExitReason::Completed);
        } else {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("RuntimeLimitError"), "{error}");
        }
    }
    Ok(())
}
