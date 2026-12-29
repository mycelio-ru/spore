use runtime::metrics::{Entity, MetricCatalog};
use server::config::ConfigFile;
use std::{path::Path, sync::Arc};

fn catalog(source: &str) -> anyhow::Result<Arc<MetricCatalog>> {
    Ok(toml::from_str::<ConfigFile>(source)?
        .resolve(Path::new("."))?
        .settings
        .metrics)
}

#[test]
fn resolves_entity_defaults_and_explicit_memory_only_bindings() {
    let source = include_str!("../../../examples/project/va/config.toml");
    let va = server::config::Config::parse(source, Path::new("."), |key| Some(key.into()))
        .unwrap()
        .project
        .settings
        .metrics;
    for (kind, id, groups) in [
        (Entity::Database, "vehicles", &["open", "requests"][..]),
        (Entity::Instance, "grabber", &["lifecycle", "restarts"]),
        (
            Entity::Channel,
            "vehicle",
            &["buffer", "traffic", "pending"],
        ),
        (Entity::Model, "yolo", &["inference"]),
        (Entity::Volume, "vehicle", &["io"]),
        (Entity::Module, "grabber", &["parse"]),
    ] {
        let d = va.bindings(kind, id).unwrap();
        assert_eq!(d.len(), 1);
        assert!(groups.iter().all(|g| d["system"].contains(*g)));
        assert_eq!(groups.len(), d["system"].len());
    }
    let bindings = r#"
[[channel]]
id="frames"
capacity=1
[[channel.metrics]]
registry="va"
collect=[]
[[channel.metrics]]
collect=["residence"]
[[database]]
id="db"
mode="embedded"
[[database.metrics]]
registry="va"
[[metrics]]
id="va"
export=false
"#;
    let mem = catalog(bindings).unwrap();
    assert!(!mem.http.enabled);
    assert!(mem.exported("va").is_none());
    assert!(mem.get("va").is_some());
    let channel = mem.bindings(Entity::Channel, "frames").unwrap();
    assert!(channel["va"].is_empty());
    assert_eq!(channel["system"].len(), 1);
    assert!(channel["system"].contains("residence"));
    let db = mem.bindings(Entity::Database, "db").unwrap();
    assert_eq!(db.len(), 1);
    assert!(db["va"].contains("requests"));
    assert!(
        catalog("[[channel]]\nid='x'\ncapacity=1")
            .unwrap()
            .bindings(Entity::Channel, "x")
            .is_none()
    );
}

#[test]
fn rejects_ambiguous_routes_and_invalid_declarations() {
    let base = "[[channel]]\nid='x'\ncapacity=1\n";
    for (source, expected) in [
        ("[metrics]", "[system.metrics]"),
        ("[[metrics]]\nid='system'", "reserved"),
        (
            "[[metrics]]\nid='x'\n[[metrics]]\nid='x'",
            "duplicate metrics",
        ),
        ("[[metrics]]\nid=''", "registry id"),
        ("[[insance.metrics]]", "insance.metrics"),
        ("[[channel.metrics]]\nregistry='no'", "unknown registry"),
        (
            "[[channel.metrics]]\n[[channel.metrics]]\nregistry='system'",
            "duplicate registry",
        ),
        ("[[channel.metrics]]\ncollect=['io']", "unknown collect"),
        (
            "[[channel.metrics]]\ncollect=['wait','wait']",
            "duplicate collect",
        ),
        ("[system.metrics]\ncollect_timeout='0ms'", "positive"),
        ("[system.metrics]\npath='/metrics?x'", "absolute HTTP path"),
        (
            "[[metrics]]\nid='x'\nconst_labels={'bad-key'='x'}",
            "valid label",
        ),
        ("[[metrics]]\nid='x'\nunknown=true", "unknown field"),
    ] {
        let error = catalog(&format!("{base}{source}")).err().expect(source);
        assert!(
            format!("{error:#}").contains(expected),
            "{source}: {error:#}"
        );
    }
}

#[tokio::test]
async fn js_instances_share_definitions_and_restarts_keep_values() -> anyhow::Result<()> {
    for restart in [false, true] {
        let config = format!(
            r#"
[[metrics]]
id="va"
[[metrics]]
id="operations"
[[module]]
name="probe"
entrypoint="worker.js"
[[instance]]
id="workers"
module="probe"
[[instance.vars]]
retry={restart}
[[instance.scheduler]]
min={workers}
max={workers}
restart={{policy="on_failure",max_retries=1,delay='1ms'}}
"#,
            workers = if restart { 1 } else { 2 }
        );
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/metrics");
        let config = toml::from_str::<ConfigFile>(&config)?.resolve(&dir)?;
        let metrics = config.settings.metrics.clone();
        let native = prometheus::IntCounter::new("native_events_total", "Native events")?;
        native.inc_by(7);
        metrics
            .get("va")
            .unwrap()
            .register(Box::new(native.clone()))?;
        let (_stop, signal) = tokio::sync::watch::channel(false);
        tokio::time::timeout(
            std::time::Duration::from_secs(8),
            server::Builder::new(config).run(signal),
        )
        .await??;
        assert_eq!(native.get(), 7);
        for (id, expected) in [("va", 2.0), ("operations", 0.0)] {
            let f = metrics
                .get(id)
                .unwrap()
                .gather()
                .into_iter()
                .find(|f| f.name() == "worker_runs_total")
                .unwrap();
            assert_eq!(f.get_metric()[0].get_counter().value(), expected);
        }
    }
    Ok(())
}

#[tokio::test]
async fn histogram_timers_and_local_values_follow_instance_lifetime() -> anyhow::Result<()> {
    for exit in ["return", "stop", "error"] {
        let config = format!(
            r#"
[[metrics]]
id="va"
[[module]]
name="probe"
entrypoint="histogram.js"
[[channel]]
id="hold"
publish = true
capacity=0
[[instance]]
id="probe"
module="probe"
[[instance.vars]]
exit="{exit}"
coarse={coarse}
[[instance.scheduler]]
min=1
max=1
restart={{policy="never"}}
"#,
            coarse = cfg!(target_os = "linux")
        );
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/metrics");
        let config = toml::from_str::<ConfigFile>(&config)?.resolve(&dir)?;
        let metrics = config.settings.metrics.clone();
        let registry = metrics.get("va").unwrap();
        let sample = |name: &str| {
            registry
                .gather()
                .into_iter()
                .find(|f| f.name() == name)
                .map(|f| f.get_metric()[0].clone())
        };
        let (stop, signal) = tokio::sync::watch::channel(false);
        let run = server::Builder::new(config).run(signal);
        let request_stop = async {
            if exit == "stop" {
                while !sample("probe_ready").is_some_and(|s| s.get_gauge().value() == 1.0) {
                    tokio::task::yield_now().await;
                }
                boa_gc::force_collect();
                assert_eq!(sample("buffered_total").unwrap().get_counter().value(), 4.0);
                stop.send(true).unwrap();
            }
        };
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(8), async {
            tokio::join!(run, request_stop)
        })
        .await?;
        if exit == "error" {
            let message = format!("{:#}", result.unwrap_err());
            assert!(message.contains("intentional probe failure"), "{message}");
        } else {
            result?;
        }
        boa_gc::force_collect();
        let success = exit != "error";
        assert_eq!(
            sample("buffered_total").unwrap().get_counter().value(),
            if success { 8.0 } else { 4.0 }
        );
        assert_eq!(
            sample("sizes").unwrap().get_histogram().sample_sum(),
            if success { 15.0 } else { 8.0 }
        );
        let coarse = cfg!(target_os = "linux");
        assert_eq!(
            sample("durations").unwrap().get_histogram().sample_count(),
            10 + u64::from(coarse) + u64::from(coarse && success)
        );
    }
    Ok(())
}

#[tokio::test]
async fn collectors_round_trip_five_types_and_release_registrations() -> anyhow::Result<()> {
    let output = tempfile::tempdir()?;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/metrics");
    let native_hist = prometheus::Histogram::with_opts(
        prometheus::HistogramOpts::new("reference_seconds", "Native observation")
            .buckets(vec![0.5, 1.0]),
    )?;
    native_hist.observe(0.75);
    let reference = prometheus::core::Collector::collect(&native_hist);
    let reference_text = prometheus::TextEncoder::new().encode_to_string(&reference)?;
    let source = format!(
        r#"
[[metrics]]
id="va"
[[metrics]]
id="second"
prefix="test"
const_labels={{board="orin"}}
[[volume]]
id="out"
path={out:?}
[[module]]
name="probe"
entrypoint="collect.js"
[[instance]]
id="probe"
module="probe"
[[instance.vars]]
reference_text={reference_text:?}
[[instance.scheduler]]
min=1
max=1
restart={{policy="never"}}
"#,
        out = output.path()
    );
    let config = toml::from_str::<ConfigFile>(&source)?.resolve(&dir)?;
    let metrics = config.settings.metrics.clone();
    metrics.get("va").unwrap().register(Box::new(native_hist))?;
    let (_stop, signal) = tokio::sync::watch::channel(false);
    tokio::time::timeout(
        std::time::Duration::from_secs(8),
        server::Builder::new(config).run(signal),
    )
    .await??;
    for id in ["va", "second"] {
        let families = metrics
            .get(id)
            .unwrap()
            .scrape(std::time::Duration::from_secs(1))
            .await;
        assert_eq!(
            families.len(),
            if id == "va" { 2 } else { 1 },
            "owner exit must unregister callbacks in {id}"
        );
        assert_eq!(
            families
                .iter()
                .find(|f| f.name().ends_with("spore_scrape_collector_errors"))
                .unwrap()
                .metric[0]
                .get_gauge()
                .value(),
            0.0
        );
    }
    let native_bytes = std::fs::read(output.path().join("native.pb"))?;
    let mut native_input = protobuf::CodedInputStream::from_bytes(&native_bytes);
    assert_eq!(
        native_input.read_message::<prometheus::proto::MetricFamily>()?,
        reference[0]
    );
    assert!(native_input.eof()?);
    let bytes = std::fs::read(output.path().join("families.pb"))?;
    let mut input = protobuf::CodedInputStream::from_bytes(&bytes);
    let mut families = Vec::new();
    while !input.eof()? {
        families.push(input.read_message::<prometheus::proto::MetricFamily>()?);
    }
    assert_eq!(families.len(), 5);
    assert!(
        families
            .iter()
            .all(|f| f.metric[0].timestamp_ms() == 1234567890123
                && f.metric[0].label[0].value() == "probe")
    );
    assert_eq!(
        families[0].metric[0].get_counter().value(),
        9007199254740993u64 as f64
    );
    assert_eq!(families[1].metric[0].get_gauge().value(), -2.5);
    assert_eq!(
        families[2].metric[0].get_histogram().bucket[0].cumulative_count(),
        2
    );
    assert_eq!(families[3].metric[0].get_summary().quantile[0].value(), 2.0);
    assert_eq!(families[4].metric[0].untyped.value(), 12.0);
    Ok(())
}

#[tokio::test]
async fn competing_instances_can_take_ownership_only_after_exit() -> anyhow::Result<()> {
    fn config(role: &str) -> anyhow::Result<server::config::Project> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/metrics");
        let s = format!(
            r#"
[[metrics]]
id="va"
[[module]]
name="probe"
entrypoint="ownership.js"
[[channel]]
id="hold"
publish = true
capacity=0
[[instance]]
id="probe"
module="probe"
[[instance.vars]]
role="{role}"
[[instance.scheduler]]
min=1
max=1
restart={{policy="never"}}
"#
        );
        toml::from_str::<ConfigFile>(&s)?
            .resolve(&dir)
            .map_err(anyhow::Error::from)
    }
    let first = config("first")?;
    let catalog = first.settings.metrics.clone();
    let (release, signal) = tokio::sync::watch::channel(false);
    let (_keep, running) = tokio::sync::watch::channel(false);
    let contender = async {
        while !catalog
            .get("va")
            .unwrap()
            .gather()
            .iter()
            .any(|f| f.name() == "owner_ready")
        {
            tokio::task::yield_now().await;
        }
        let mut next = config("contender")?;
        next.settings.metrics = catalog.clone();
        let result = server::Builder::new(next).run(running.clone()).await;
        release.send(true)?;
        result.map_err(anyhow::Error::from)
    };
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        tokio::try_join!(
            async {
                server::Builder::new(first)
                    .run(signal)
                    .await
                    .map_err(anyhow::Error::from)
            },
            contender
        )
    })
    .await??;
    let mut next = config("replacement")?;
    next.settings.metrics = catalog;
    server::Builder::new(next)
        .run(running)
        .await
        .map_err(Into::into)
}
