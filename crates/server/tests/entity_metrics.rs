use anyhow::{Context, Result};
use runtime::metrics::MetricRegistry;
use server::{Builder, config::ConfigFile};
use std::time::Duration;
use tokio::sync::watch;

fn sample(registry: &MetricRegistry, name: &str, labels: &[(&str, &str)]) -> Option<f64> {
    let family = registry.gather().into_iter().find(|f| f.name() == name)?;
    let sample = family.get_metric().iter().find(|s| {
        labels.iter().all(|(k, v)| {
            s.get_label()
                .iter()
                .any(|l| l.name() == *k && l.value() == *v)
        })
    })?;
    Some(match family.type_() {
        prometheus::proto::MetricType::GAUGE => sample.get_gauge().value(),
        prometheus::proto::MetricType::HISTOGRAM => sample.get_histogram().sample_count() as f64,
        _ => sample.get_counter().value(),
    })
}

#[tokio::test]
async fn ping_pong_shares_one_thread_and_runs_with_default_placement() -> Result<()> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/pp");
    let project = include_str!("../../../examples/project/pp/config.toml");
    for threads in [Some(1), None] {
        let mut source = format!("[system.metrics]\nenabled = true\n{project}");
        if threads.is_none() {
            source = source.replace("instance_threads = 1", "");
        }
        let config = toml::from_str::<ConfigFile>(&source)?.resolve(&dir)?;
        assert_eq!(config.settings.instance_threads.map(|n| n.get()), threads);
        let metrics = config.settings.metrics.clone();
        let registry = metrics.get("system").unwrap();
        let (shutdown, stop) = watch::channel(false);
        let run = Builder::new(config).run(stop);
        let monitor = async {
            while sample(
                registry,
                "spore_channel_delivered_total",
                &[("channel", "replies")],
            )
            .unwrap_or_default()
                < 3.
            {
                tokio::task::yield_now().await;
            }
            shutdown.send(true)?;
            Ok::<_, anyhow::Error>(())
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::try_join!(async { run.await.map_err(anyhow::Error::from) }, monitor)
        })
        .await??;
        for group in ["ping", "pong"] {
            assert_eq!(
                sample(registry, "spore_instance_starts_total", &[("group", group)]),
                Some(1.)
            );
            assert_eq!(
                sample(registry, "spore_instance_running", &[("group", group)]),
                Some(0.)
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn counts_concurrent_runs_shutdown_and_scheduled_retry() -> Result<()> {
    shutdown_with_retry(false).await?;
    shutdown_with_retry(true).await
}

async fn shutdown_with_retry(disconnect: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("hold.js"),
        "await Channel.get('hold').recv();",
    )?;
    std::fs::write(
        dir.path().join("done.js"),
        "Metric.get('system').counter('ready_total', {help:'Completed workers'}).inc();",
    )?;
    std::fs::write(dir.path().join("bad.js"), "const =")?;
    let config = toml::from_str::<ConfigFile>(
        r#"
[system.metrics]
enabled=true
[[metrics]]
id='ops'
[[channel]]
id='hold'
publish = true
capacity=0
[[module]]
name='hold'
entrypoint='hold.js'
[[module.metrics]]
collect=['contexts','parse']
[[module]]
name='done'
entrypoint='done.js'
[[module.metrics]]
collect=['contexts']
[[module]]
name='bad'
entrypoint='bad.js'
[[module.metrics]]
collect=['contexts']
[[instance]]
id='workers'
module='hold'
[[instance.scheduler]]
min=2
max=2
[[instance]]
id='bad'
module='bad'
[[instance.scheduler]]
min=1
max=1
restart={policy="on_failure",delay='60s',max_retries=1}
[[instance.metrics]]
collect=['lifecycle','restarts','duration']
[[instance.metrics]]
registry='ops'
collect=['restarts']
[[instance]]
id='done'
module='done'
[[instance]]
id='quiet'
module='done'
[[instance.metrics]]
collect=[]
"#,
    )?
    .resolve(dir.path())?;
    let metrics = config.settings.metrics.clone();
    let system = metrics.get("system").unwrap();
    let ops = metrics.get("ops").unwrap();
    let count = |metric, group| sample(system, metric, &[("group", group)]);
    let (stop, signal) = watch::channel(false);
    let monitor = async {
        while count("spore_instance_running", "workers") != Some(2.)
            // A context is counted before its entrypoint has finished loading.
            || sample(system, "spore_module_parse_total", &[("module", "hold"), ("result", "ok")]) != Some(2.)
            || count("spore_instance_restarts_scheduled_total", "bad") != Some(1.)
            || count("spore_instance_exits_total", "done") != Some(1.)
            || sample(system, "ready_total", &[]) != Some(2.)
            // Both groups signal from JS before the executor finishes the context.
            || sample(system, "spore_js_contexts_active", &[("module", "done")]) != Some(0.)
        {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            sample(system, "spore_js_contexts_active", &[("module", "hold")]),
            Some(2.)
        );
        if disconnect {
            drop(stop);
        } else {
            stop.send(true).unwrap();
        }
    };
    let (run, ()) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(Builder::new(config).run(signal), monitor)
    })
    .await?;
    if disconnect {
        assert_eq!(run.unwrap_err().to_string(), "stop signal disconnected");
    } else {
        run?;
    }
    for (module, result, n) in [
        ("hold", "stopped", 2.),
        ("bad", "error", 1.),
        ("done", "ok", 2.),
    ] {
        assert_eq!(
            sample(system, "spore_js_contexts_active", &[("module", module)]),
            Some(0.)
        );
        assert_eq!(
            sample(
                system,
                "spore_js_context_creation_duration_seconds",
                &[("module", module)]
            ),
            Some(n)
        );
        assert_eq!(
            sample(
                system,
                "spore_js_context_lifetime_seconds",
                &[("module", module), ("result", result)]
            ),
            Some(n)
        );
    }
    assert_eq!(sample(ops, "spore_js_contexts_active", &[]), None);
    assert_eq!(count("spore_instance_running", "workers"), Some(0.));
    assert_eq!(count("spore_instance_starts_total", "bad"), Some(1.));
    assert_eq!(
        count("spore_instance_run_duration_seconds", "bad"),
        Some(1.)
    );
    for (group, reason, n) in [
        ("workers", "stopped", 2.),
        ("bad", "failed", 1.),
        ("done", "completed", 1.),
    ] {
        assert_eq!(
            sample(
                system,
                "spore_instance_exits_total",
                &[("group", group), ("reason", reason)]
            ),
            Some(n)
        );
    }
    assert_eq!(count("spore_instance_starts_total", "quiet"), None);
    assert_eq!(sample(system, "ready_total", &[]), Some(2.));
    assert_eq!(
        sample(
            ops,
            "spore_instance_restarts_scheduled_total",
            &[("group", "bad")]
        ),
        Some(1.)
    );
    assert_eq!(sample(ops, "spore_instance_starts_total", &[]), None);
    Ok(())
}

#[tokio::test]
async fn http_survives_last_instance_and_releases_waiting_handler_on_shutdown() -> Result<()> {
    use http::http::{Method, StatusCode};
    use runtime::http::HttpRequest;

    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("worker.js"), "await Promise.resolve();")?;
    std::fs::write(
        dir.path().join("handler.js"),
        "export async function hold() { await Channel.get('hold').recv(); }",
    )?;
    let config = toml::from_str::<ConfigFile>(
        r#"
        [system.metrics]
        enabled=true
        [[channel]]
        id="hold"
        capacity=0
        publish=true
        [[module]]
        name="worker"
        entrypoint="worker.js"
        [[instance]]
        id="worker"
        module="worker"
        [[module]]
        name="handler"
        entrypoint="handler.js"
        [[http-server]]
        id="api"
        listen="127.0.0.1:0"
        module="handler"
        [[http-server.endpoint]]
        method="GET"
        path="/"
        handler="hold"
    "#,
    )?
    .resolve(dir.path())?;
    let metrics = config.settings.metrics.clone();
    let handler = config.settings.modules["handler"].clone();
    let builder = Builder::new(config);
    let hold = builder.runtime.channel("hold").unwrap();
    let (shutdown, mut stop) = watch::channel(false);
    let prepared = builder.prepare(stop.clone()).await?;
    let http = prepared.dispatcher();
    let request = || HttpRequest {
        method: Method::GET,
        uri: "/".parse().unwrap(),
        headers: Default::default(),
        body: vec![],
        upgrade: None,
        params: vec![],
    };
    let run = prepared.run(stop.clone());
    let client = async {
        while sample(
            metrics.get("system").unwrap(),
            "spore_instance_exits_total",
            &[("reason", "completed")],
        ) != Some(1.)
        {
            tokio::task::yield_now().await;
        }
        let (response, ()) = tokio::join!(
            http.call(handler.clone(), "hold".into(), request()),
            async {
                assert!(hold.wait_writable(&mut stop).await);
                shutdown.send(true).unwrap();
            }
        );
        assert_eq!(response.err(), Some(StatusCode::SERVICE_UNAVAILABLE));
    };
    let (result, ()) =
        tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(run, client) }).await?;
    result?;
    assert!(hold.try_send(runtime::Message::default()).is_err());
    assert_eq!(
        http.call(handler, "hold".into(), request()).await.err(),
        Some(StatusCode::SERVICE_UNAVAILABLE)
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated SurrealDB with SPORE_DB_TEST_PORT and SPORE_DB_TEST_PASSWORD"]
async fn database_metrics_follow_sessions_transactions_and_cancellation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("main.js"),
        r#"
const db=Database.get("test");
await db.signin({user:"root",pass:Instance.getVar("password")});
await db.use({namespace:"spore_metrics_test",database:"acceptance"});
await db.query("DEFINE NAMESPACE IF NOT EXISTS spore_metrics_test; DEFINE DATABASE IF NOT EXISTS acceptance; DEFINE TABLE IF NOT EXISTS reading");
await db.create("reading").content({value:3});
const other=await db.forkSession();
await other.query("RETURN 1; RETURN 2");
const tx=await other.beginTransaction();
await tx.query("RETURN 3");
await tx.cancel();
try { await db.query("THROW 'intentional'"); } catch (_) {}
await other.queryStats("RETURN 1; THROW 'intentional'");
await db.query("SLEEP 10s");
"#,
    )?;
    let port: u16 = std::env::var("SPORE_DB_TEST_PORT")?.parse()?;
    let password = toml::Value::String(std::env::var("SPORE_DB_TEST_PASSWORD")?);
    let config = toml::from_str::<ConfigFile>(&format!(
        r#"
[[database]]
id='test'
mode='external'
endpoint='ws://127.0.0.1:{port}'
namespace='spore_metrics_test'
database='acceptance'
[[database.metrics]]
collect=['open','requests','statements']
[[module]]
name='main'
entrypoint='main.js'
[[instance]]
id='main'
module='main'
[[instance.vars]]
password={password}
[[instance.scheduler]]
min=1
max=1
restart={{policy='never'}}
"#
    ))?
    .resolve(dir.path())?;
    let metrics = config.settings.metrics.clone();
    let system = metrics.get("system").unwrap();
    let db = &[("database", "test")];
    let request = |op, result| {
        sample(
            system,
            "spore_database_requests_total",
            &[("database", "test"), ("operation", op), ("result", result)],
        )
    };
    let (stop, signal) = watch::channel(false);
    let run = Builder::new(config).run(signal);
    tokio::pin!(run);
    tokio::time::timeout(Duration::from_secs(8), async {
        tokio::select! {
            result = &mut run => {result?; anyhow::bail!("probe exited before cancellation");}
            () = async {
                while request("queryStats","statement_error") != Some(1.) || sample(system,"spore_database_requests_in_flight",db) != Some(1.) {
                    tokio::task::yield_now().await;
                }
            } => {}
        }
        stop.send(true)?;
        run.await.map_err(anyhow::Error::from)
    }).await.context("wait for the validated operations and pending query")??;
    assert_eq!(
        sample(
            system,
            "spore_database_open_total",
            &[("database", "test"), ("result", "ok")]
        ),
        Some(1.)
    );
    assert_eq!(
        sample(system, "spore_database_open_duration_seconds", db),
        Some(1.)
    );
    for (op, result, n) in [
        ("create", "ok", 1.),
        ("query", "ok", 3.),
        ("query", "statement_error", 1.),
        ("query", "cancelled", 1.),
        ("cancel", "ok", 1.),
    ] {
        assert_eq!(request(op, result), Some(n), "{op}/{result}");
    }
    assert_eq!(
        sample(
            system,
            "spore_database_request_duration_seconds",
            &[("operation", "query")]
        ),
        Some(5.)
    );
    assert_eq!(
        sample(system, "spore_database_requests_in_flight", db),
        Some(0.)
    );
    assert_eq!(
        sample(system, "spore_database_statement_duration_seconds", db),
        Some(2.)
    );
    Ok(())
}

#[tokio::test]
async fn channel_metrics_share_native_and_js_traffic_across_restarts() -> Result<()> {
    use channel::Operation;
    use runtime::Message;
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("consumer.js"),
        r#"
const frames = Channel.get("frames");
if (frames.tryRecv() !== undefined) {
    const families = await Metric.get("system").gather();
    const read = name => families.find(f => f.name === "spore_channel_" + name)
        .metrics.find(m => m.labels.channel === "frames").value;
    if (read("accepted_total") !== 5 || read("delivered_total") !== 1 ||
        read("dropped_total") !== 4 || read("queue_depth") !== 0)
        throw Error("unexpected channel balance");
    Channel.get("meeting").recv();
    throw Error("restart after reading the most recent frame");
}
await frames.send(Message.builder().build());
"#,
    )?;
    let config = toml::from_str::<ConfigFile>(
        r#"
[system.metrics]
enabled=true
[[metrics]]
id="ops"
[[module]]
name="consumer"
entrypoint="consumer.js"
[[instance]]
id="consumer"
module="consumer"
[[instance.scheduler]]
min=1
max=1
restart={policy="on_failure",delay='1ms',max_retries=1}
[[channel]]
id="frames"
publish = true
capacity=1
policy="drop"
[[channel.metrics]]
collect=["buffer","traffic","pending","wait","residence"]
[[channel.metrics]]
registry="ops"
collect=["traffic","residence"]
[[channel]]
id="meeting"
publish = true
capacity=0
[[channel.metrics]]
collect=["buffer","traffic","pending","wait","residence"]
[[channel]]
id="default"
capacity=1
[[channel]]
id="quiet"
capacity=1
[[channel.metrics]]
collect=[]
"#,
    )?
    .resolve(dir.path())?;
    let owner = config.settings.groups["consumer"].new_instance().id;
    let metrics = config.settings.metrics.clone();
    let system = metrics.get("system").unwrap();
    let ops = metrics.get("ops").unwrap();
    let value = |name, ch| sample(system, name, &[("channel", ch)]);
    let run = Builder::new(config);
    let frames = run.runtime.channel("frames").unwrap();
    for _ in 0..5 {
        frames.try_send(Message::default()).unwrap();
    }
    assert_eq!(value("spore_channel_dropped_total", "frames"), Some(4.));
    assert_eq!(frames.dropped(), 4);
    let (_stop, signal) = watch::channel(false);

    let meeting = run.runtime.channel("meeting").unwrap();
    assert!(meeting.try_send(Message::default()).is_err());
    assert_eq!(value("spore_channel_accepted_total", "meeting"), Some(0.));
    assert_eq!(value("spore_channel_delivered_total", "meeting"), Some(0.));
    let direct = meeting.recv(owner);
    meeting.try_send(Message::default()).unwrap();
    let Operation::Pending(read) = direct else {
        panic!("expected a waiting reader")
    };
    read.await?;
    let Operation::Pending(write) = meeting.send(owner, Message::default()) else {
        panic!("expected a waiting writer")
    };
    assert!(meeting.try_recv().unwrap().is_some());
    write.await?;
    assert_eq!(value("spore_channel_queue_depth", "meeting"), Some(0.));
    assert_eq!(
        value("spore_channel_queue_residence_seconds", "meeting"),
        None
    );

    let block = run.runtime.channel("default").unwrap();
    assert!(matches!(
        block.send(owner, Message::default()),
        Operation::Ready(())
    ));
    let Operation::Pending(next) = block.send(owner, Message::default()) else {
        panic!("expected backpressure")
    };
    assert!(block.try_recv().unwrap().is_some());
    next.await?;
    assert_eq!(value("spore_channel_accepted_total", "default"), Some(2.));
    assert_eq!(value("spore_channel_delivered_total", "default"), Some(1.));
    assert_eq!(value("spore_channel_queue_depth", "default"), Some(1.));
    assert_eq!(
        value("spore_channel_queue_residence_seconds", "default"),
        None
    );
    assert_eq!(
        value("spore_channel_wait_duration_seconds", "default"),
        None
    );
    assert_eq!(value("spore_channel_capacity", "quiet"), None);

    tokio::time::timeout(Duration::from_secs(8), run.run(signal)).await??;
    let Operation::Pending(eof) = meeting.recv(owner) else {
        panic!("expected pending read")
    };
    meeting.close()?;
    assert_eq!(eof.await, Err(channel::WaitError::Closed));
    assert_eq!(
        sample(
            system,
            "spore_channel_wait_duration_seconds",
            &[
                ("channel", "meeting"),
                ("operation", "recv"),
                ("outcome", "closed")
            ]
        ),
        Some(1.)
    );
    assert_eq!(value("spore_channel_capacity", "frames"), Some(1.));
    assert_eq!(value("spore_channel_queue_depth", "frames"), Some(1.));
    for registry in [system, ops] {
        assert_eq!(
            sample(
                registry,
                "spore_channel_accepted_total",
                &[("channel", "frames")]
            ),
            Some(6.)
        );
        assert_eq!(
            sample(
                registry,
                "spore_channel_delivered_total",
                &[("channel", "frames")]
            ),
            Some(1.)
        );
        for (outcome, n) in [("delivered", 1.), ("dropped", 4.)] {
            assert_eq!(
                sample(
                    registry,
                    "spore_channel_queue_residence_seconds",
                    &[("channel", "frames"), ("outcome", outcome)]
                ),
                Some(n)
            );
        }
    }
    assert_eq!(
        sample(ops, "spore_channel_capacity", &[("channel", "frames")]),
        None
    );
    assert_eq!(
        sample(
            system,
            "spore_channel_wait_duration_seconds",
            &[
                ("channel", "meeting"),
                ("operation", "recv"),
                ("outcome", "cancelled")
            ]
        ),
        Some(1.)
    );
    assert_eq!(
        sample(
            system,
            "spore_channel_pending_operations",
            &[("channel", "meeting"), ("operation", "recv")]
        ),
        Some(0.)
    );
    assert_eq!(value("spore_channel_accepted_total", "meeting"), Some(2.));
    assert_eq!(value("spore_channel_delivered_total", "meeting"), Some(2.));
    Ok(())
}

#[tokio::test]
async fn model_volume_module_metrics_follow_selected_registries() -> Result<()> {
    for optional in [false, true] {
        let dir = tempfile::tempdir()?;
        let model_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/project/inference/model/double.onnx");
        std::fs::copy(model_path, dir.path().join("double.onnx"))?;
        std::fs::write(
            dir.path().join("worker.js"),
            r#"
async function fails(call) {
    try { await call(); } catch (_) { return; }
    throw Error("expected an error");
}
const m = Model.get("double");
const input = Tensor.fromTypedArray(new Float32Array([1, 2, 3]), [1, 3]);
await Promise.all([m.run(input), m.run(input)]);
await fails(() => m.run(Tensor.fromShape([3])));
await fails(() => m.run("invalid before dispatch"));
const v = Volume.get("files");
const f = v.get("sample.bin");
await f.write(Uint8Array.of(1, 2, 3, 4));
const tail = await f.read({offset: 3, size: 12});
if (tail.length !== 1 || tail[0] !== 4) throw Error("unexpected range");
await f.read({offset: 4, size: 12});
await fails(() => v.get("absent").read());
await fails(() => Volume.get("readonly").get("other").write(Uint8Array.of(1)));
if (v.find().length !== 1) throw Error("unexpected file count");
"#,
        )?;
        std::fs::write(dir.path().join("broken.js"), "const =")?;
        let binding = |kind, collect| {
            if optional {
                format!("[[{kind}.metrics]]\nregistry='observed'\ncollect=[{collect}]")
            } else {
                String::new()
            }
        };
        let model = binding("model", "'inference','queue'");
        let volume = binding("volume", "'io','timing'");
        let module = binding("module", "'parse','timing'");
        let source = format!(
            r#"
[system.metrics]
enabled={enabled}
[[metrics]]
id='observed'
[[model]]
id='double'
engine='onnxruntime'
path='double.onnx'
{model}
[[volume]]
id='files'
path='files'
{volume}
[[volume]]
id='readonly'
path='files'
read_only=true
{volume}
[[module]]
name='worker'
entrypoint='worker.js'
{module}
[[module]]
name='broken'
entrypoint='broken.js'
{module}
[[instance]]
id='run'
module='worker'
[[instance.scheduler]]
min=1
max=1
restart={{policy='never'}}
[[instance]]
id='invalid'
module='broken'
[[instance.scheduler]]
min=1
max=1
restart={{policy='never'}}
"#,
            enabled = !optional
        );
        let config = toml::from_str::<ConfigFile>(&source)?.resolve(dir.path())?;
        let metrics = config.settings.metrics.clone();
        let (selected, other) = if optional {
            ("observed", "system")
        } else {
            ("system", "observed")
        };
        let reg = metrics.get(selected).unwrap();
        let (_stop, signal) = watch::channel(false);
        let err = Builder::new(config).run(signal).await.unwrap_err();
        assert!(format!("{err:#}").contains("broken.js"), "{err:#}");
        for (result, count) in [("ok", 2.), ("error", 1.)] {
            let labels = &[("model", "double"), ("provider", "cpu"), ("result", result)];
            assert_eq!(
                sample(reg, "spore_model_inference_total", labels),
                Some(count)
            );
            assert_eq!(
                sample(reg, "spore_model_inference_duration_seconds", labels),
                Some(count)
            );
        }
        assert_eq!(
            sample(
                reg,
                "spore_model_queue_duration_seconds",
                &[("model", "double"), ("provider", "cpu")]
            ),
            optional.then_some(3.)
        );
        for (id, result) in [("worker", "ok"), ("broken", "error")] {
            assert_eq!(
                sample(
                    reg,
                    "spore_module_parse_total",
                    &[("module", id), ("result", result)]
                ),
                Some(1.)
            );
            assert_eq!(
                sample(
                    reg,
                    "spore_module_parse_duration_seconds",
                    &[("module", id)]
                ),
                optional.then_some(1.)
            );
        }
        for (id, op, result, count) in [
            ("files", "write", "ok", 1.),
            ("files", "read", "ok", 2.),
            ("files", "read", "error", 1.),
            ("files", "find", "ok", 1.),
            ("readonly", "write", "error", 1.),
        ] {
            assert_eq!(
                sample(
                    reg,
                    "spore_volume_operations_total",
                    &[("volume", id), ("operation", op), ("result", result)]
                ),
                Some(count)
            );
        }
        assert_eq!(
            sample(
                reg,
                "spore_volume_operation_duration_seconds",
                &[("volume", "files"), ("operation", "read")]
            ),
            optional.then_some(3.)
        );
        assert_eq!(
            sample(reg, "spore_volume_read_bytes_total", &[("volume", "files")]),
            Some(1.)
        );
        assert_eq!(
            sample(
                reg,
                "spore_volume_written_bytes_total",
                &[("volume", "files")]
            ),
            Some(4.)
        );
        assert_eq!(
            sample(
                reg,
                "spore_volume_written_bytes_total",
                &[("volume", "readonly")]
            ),
            Some(0.)
        );
        for name in [
            "spore_model_inference_total",
            "spore_volume_operations_total",
            "spore_module_parse_total",
        ] {
            assert_eq!(sample(metrics.get(other).unwrap(), name, &[]), None);
        }
    }
    Ok(())
}

#[test]
fn volume_stream_counts_only_successfully_transferred_bytes() -> Result<()> {
    use prometheus::{IntCounter, IntCounterVec, Opts};
    use std::io::Read;
    use volume::metrics::{Io, Metrics};

    let dir = tempfile::tempdir()?;
    let io = Io {
        operations: IntCounterVec::new(
            Opts::new("operations_total", "Operations"),
            &["operation", "result"],
        )?,
        read_bytes: IntCounter::new("read_bytes_total", "Read bytes")?,
        written_bytes: IntCounter::new("written_bytes_total", "Written bytes")?,
    };
    let volume = volume::Volume::open_with_metrics(
        dir.path(),
        false,
        Metrics {
            io: Some(io.clone()),
            timing: None,
        },
    )?;
    volume.write_from("backup", &b"complete"[..])?;
    // The second read fails with EISDIR after the first chunk reached the staging file.
    let broken = (&b"partial"[..]).chain(std::fs::File::open(dir.path())?);
    assert!(volume.write_from("backup", broken).is_err());
    let mut output = Vec::new();
    assert_eq!(volume.read_into("backup", &mut output)?, 8);
    assert_eq!(output, b"complete");
    assert_eq!(io.written_bytes.get(), 8);
    assert_eq!(io.read_bytes.get(), 8);
    for (op, result) in [("write", "ok"), ("write", "error"), ("read", "ok")] {
        assert_eq!(io.operations.with_label_values(&[op, result]).get(), 1);
    }
    Ok(())
}
