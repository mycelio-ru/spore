use server::config::{ConfigFile, Project};
use std::path::Path;
use std::sync::Arc;

const GROUPS: &str = r#"
[runtime]
module_dir = "js"
[[module]]
name = "worker"
entrypoint = "./worker.js"
[[instance]]
id = "front"
module = "worker"
[[instance.vars]]
camera = "front"
[[instance.vars]]
port = 42
[[instance.scheduler]]
min = 0
max = 2
[[instance]]
id = "rear"
module = "worker"
[[instance.vars]]
camera = "rear"
"#;

fn resolve(source: &str) -> anyhow::Result<Project> {
    toml::from_str::<ConfigFile>(source)?
        .resolve(Path::new("deployment"))
        .map_err(anyhow::Error::from)
}

#[test]
fn groups_share_code_and_keep_their_own_settings_and_run_ids() {
    let config = resolve(GROUPS).unwrap();
    let front = &config.settings.groups["front"];
    let rear = &config.settings.groups["rear"];
    assert!(Arc::ptr_eq(&front.module, &rear.module));
    assert_eq!(
        front.module.entrypoint,
        Path::new("deployment/js/worker.js")
    );
    assert_eq!(front.vars["camera"].as_str(), Some("front"));
    assert_eq!(rear.vars["camera"].as_str(), Some("rear"));
    assert_eq!(front.vars["port"].as_integer(), Some(42));
    assert!(!rear.vars.contains_key("port"));
    assert_eq!((front.scale.min, front.scale.max), (0, 2));
    assert_eq!((rear.scale.min, rear.scale.max), (1, 1));

    let first = front.new_instance();
    let second = front.new_instance();
    assert_eq!(first.group_id, "front");
    assert_eq!(first.group_id, second.group_id);
    assert_ne!(first.id, second.id);
    assert_ne!(rear.new_instance().id, first.id);
}

#[test]
fn rejects_unknown_modules_and_ambiguous_group_settings() {
    for (extra, message) in [
        (
            "[[instance]]\nid='side'\nmodule='missing'",
            "instance group 'side' references unknown module 'missing'",
        ),
        (
            "[[instance]]\nid='front'\nmodule='worker'",
            "duplicate instance group 'front'",
        ),
        (
            "[[module]]\nname='worker'\nentrypoint='other.js'",
            "duplicate module 'worker'",
        ),
        ("[[instance.scheduler]]\nmin=2\nmax=1", "min exceeds max"),
        (
            "[[instance.scheduler]]\nmin=1\nmax=2\n[[instance.scheduler]]\nmin=0\nmax=2",
            "multiple scheduler entries",
        ),
        (
            "[[instance.vars]]\ncamera='side'",
            "duplicate variable 'camera'",
        ),
    ] {
        let err = resolve(&format!("{GROUPS}{extra}"))
            .err()
            .expect("invalid config");
        assert!(err.to_string().contains(message), "{err}");
    }
}

#[test]
fn validates_channel_declarations_before_launch() {
    for (decl, expected) in [
        (
            "capacity=0\npolicy='drop'",
            "drop requires positive capacity",
        ),
        (
            "capacity=1\n[[channel]]\nid='data'\ncapacity=0",
            "duplicate channel 'data'",
        ),
        ("capacity=1\npolicy='ignore'", "unknown variant"),
        ("capacity=1\npublish='true'", "boolean"),
    ] {
        let err = resolve(&format!("[[channel]]\nid='data'\n{decl}"))
            .err()
            .unwrap();
        assert!(err.to_string().contains(expected), "{err}");
    }
}

#[tokio::test]
async fn js_can_open_only_explicitly_published_channels() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("worker.js"),
        r#"
        for (const id of ["implicit", "private", "missing"]) {
            try { Channel.get(id); }
            catch (e) { if (e instanceof ReferenceError) continue; throw e; }
            throw Error("unexpected access to " + id);
        }
        await Channel.get("public").send(Message.builder().build());
    "#,
    )?;
    let config = toml::from_str::<ConfigFile>(
        r#"
        [[module]]
        name = "worker"
        entrypoint = "worker.js"
        [[instance]]
        id = "worker"
        module = "worker"
        [[channel]]
        id = "implicit"
        capacity = 1
        [[channel]]
        id = "private"
        publish = false
        capacity = 1
        [[channel]]
        id = "public"
        publish = true
        capacity = 1
    "#,
    )?
    .resolve(dir.path())?;
    let builder = server::Builder::new(config);
    for id in ["implicit", "private"] {
        let channel = builder.runtime.channel(id).unwrap();
        let packet = runtime::Message::default();
        channel.try_send(packet.clone()).unwrap();
        assert!(Arc::ptr_eq(&packet, &channel.try_recv().unwrap().unwrap()));
    }
    assert!(builder.runtime.channel("missing").is_none());
    let public = builder.runtime.channel("public").unwrap();
    let (_stop, signal) = tokio::sync::watch::channel(false);
    builder.run(signal).await?;
    assert!(
        public.try_recv().unwrap().is_some(),
        "missing JS confirmation"
    );
    Ok(())
}

#[test]
fn rejects_duplicate_volumes_and_unimplemented_backends() {
    let volume = "[[volume]]\nid='data'\npath='data'\n";
    for config in [
        volume.repeat(2),
        format!("{volume}backend='memory'"),
        format!("{volume}backend='s3'"),
    ] {
        assert!(resolve(&config).is_err());
    }
}

#[test]
fn resolves_models_by_id_without_opening_weights_or_devices() {
    use server::config::{ModelConfig, ModelProvider};

    assert!(resolve(GROUPS).unwrap().resources.models.is_empty());
    let declaration = "[[model]]\nid='cpu'\nengine='onnxruntime'\npath='weights/double.onnx'\n";
    let config = resolve(&format!(
        "{GROUPS}{declaration}{}provider='cuda'\n{}provider='cuda'\ndevice_id=3",
        declaration.replace("'cpu'", "'gpu'"),
        declaration.replace("'cpu'", "'gpu3'"),
    ))
    .unwrap();
    for (id, expected) in [
        ("cpu", ModelProvider::Cpu),
        ("gpu", ModelProvider::Cuda { device_id: 0 }),
        ("gpu3", ModelProvider::Cuda { device_id: 3 }),
    ] {
        let ModelConfig::OnnxRuntime { path, provider } = &config.resources.models[id] else {
            panic!("expected ONNX")
        };
        assert_eq!(*provider, expected);
        assert_eq!(path, Path::new("deployment/weights/double.onnx"));
    }
}

#[test]
fn memory_requires_a_dedicated_embedding_model_when_configured() {
    let source = r#"
        [runtime]
        embedding_model = "emb"
        [[model]]
        id = "emb"
        engine = "openai-embeddings"
        base_url = "https://example.invalid/v1/"
        model = "encoder"
    "#;
    let config = resolve(source).unwrap();
    let server::config::ModelConfig::OpenAiEmbeddings(model) = &config.resources.models["emb"]
    else {
        panic!("expected embeddings");
    };
    assert_eq!(
        model.endpoint.as_str(),
        "https://example.invalid/v1/embeddings"
    );
    for invalid in [
        source.replace("embedding_model = \"emb\"", "embedding_model = \"missing\""),
        source.replace("openai-embeddings", "openai-chat"),
        format!("{source}stream = true"),
        format!("{source}enable_thinking = false"),
        format!("{source}[model.capabilities]\ntools = true"),
    ] {
        assert!(resolve(&invalid).is_err());
    }
}

#[test]
fn rejects_invalid_model_declarations() {
    let valid = "[[model]]\nid='test'\nengine='onnxruntime'\npath='net.onnx'\n";
    for (source, message) in [
        (valid.repeat(2), "duplicate model 'test'"),
        (valid.replace("'test'", "''"), "model id must be nonempty"),
        (valid.replace("'net.onnx'", "''"), "path must be nonempty"),
        (valid.replace("onnxruntime", "other"), "unknown variant"),
        (
            format!("{valid}provider='other'"),
            "unknown provider 'other'",
        ),
        (
            format!("{valid}device_id=0"),
            "device_id requires provider 'cuda'",
        ),
        (
            format!("{valid}provider='cpu'\ndevice_id=1"),
            "device_id requires provider 'cuda'",
        ),
        (
            format!("{valid}provider='cuda'\ndevice_id=-1"),
            "device_id must be nonnegative",
        ),
    ] {
        let error = resolve(&source).err().expect("invalid model configuration");
        assert!(error.to_string().contains(message), "{error}");
    }
}

#[test]
fn resolves_named_databases_without_connecting_or_reading_credentials() {
    use server::config::DatabaseMode;

    assert!(resolve(GROUPS).unwrap().resources.databases.is_empty());
    let first =
        "[[database]]\nid='vehicles'\nmode='external'\nendpoint='wss://db.example.test:8443'\n";
    let config = resolve(first).unwrap();
    assert_eq!(config.resources.databases.len(), 1);
    let vehicles = &config.resources.databases["vehicles"];
    assert_eq!(vehicles.namespace, "spore");
    assert_eq!(vehicles.database, "spore");
    assert!(matches!(
        vehicles.mode,
        DatabaseMode::External { auth: None, .. }
    ));

    let source = format!(
        "{first}namespace='va'\ndatabase='registry'\nusername='VA_USER'\npassword='VA_PASS'\n{}namespace='logs'\ndatabase='events'\nusername='LOGS_USER'\npassword='LOGS_PASS'",
        first.replace("vehicles", "audit")
    );
    let config = resolve(&source).unwrap();
    assert_eq!(config.resources.databases.len(), 2);
    for (id, ns, db, user, pass) in [
        ("vehicles", "va", "registry", "VA_USER", "VA_PASS"),
        ("audit", "logs", "events", "LOGS_USER", "LOGS_PASS"),
    ] {
        let settings = &config.resources.databases[id];
        assert_eq!(settings.namespace, ns);
        assert_eq!(settings.database, db);
        let DatabaseMode::External {
            endpoint,
            auth: Some(auth),
        } = &settings.mode
        else {
            panic!("expected an authenticated external database");
        };
        assert_eq!(endpoint.as_str(), "wss://db.example.test:8443/");
        assert_eq!(auth.username, user);
        assert_eq!(auth.password, pass);
    }
}

#[test]
fn database_read_retry_is_configured_per_connection() {
    let example = include_str!("../../../docs/ai/database.md")
        .split_once("### Повторные попытки")
        .unwrap()
        .1
        .split_once("```toml")
        .unwrap()
        .1
        .split_once("```")
        .unwrap()
        .0;
    let project = format!(
        r#"
        {example}
        [[database]]
        id="events"
        mode="external"
        endpoint="http://localhost"
        [database.retry]
        initial_delay="125ms"
        max_delay="1s"
        max_attempts=5
        multiplier=3
        jitter=false
        [[database]]
        id="once"
        mode="external"
        endpoint="ws://localhost"
        [database.retry]
        enabled=false
        max_attempts=10
    "#
    );
    let config = resolve(&project).unwrap();
    let reports = config.resources.databases["reports"].retry;
    assert_eq!(reports.max_attempts.get(), 3);
    assert_eq!((reports.initial_delay_ms, reports.max_delay_ms), (50, 500));
    assert_eq!(reports.multiplier.get(), 2);
    assert!(reports.jitter);
    let events = config.resources.databases["events"].retry;
    assert_eq!(events.max_attempts.get(), 5);
    assert_eq!((events.initial_delay_ms, events.max_delay_ms), (125, 1000));
    assert_eq!(events.multiplier.get(), 3);
    assert!(!events.jitter);
    assert_eq!(
        config.resources.databases["once"].retry.max_attempts.get(),
        1
    );

    for invalid in [
        "max_attempts=0",
        "enabled=1",
        "unknown='secret-marker'",
        "jitter='secret-marker'",
        "initial_delay='secret-marker'",
        "initial_delay='0ms'",
        "max_delay='49ms'",
        "max_delay='4294967296ms'",
        "multiplier=0",
        "multiplier=1.5",
        "multiplier=nan",
    ] {
        let err = resolve(&format!(
            "[runtime.database]\nendpoint='ws://localhost'\n[runtime.database.retry]\n{invalid}"
        ))
        .err()
        .expect("invalid retry policy");
        assert!(
            err.to_string().contains("runtime.database: ") && err.to_string().contains("retry"),
            "{err}"
        );
        assert!(!format!("{err:?}").contains("secret-marker"));
    }
}

#[test]
fn system_database_is_external_and_private() {
    let source = include_str!("../../../docs/ai/memory.md")
        .split_once("## Хранение в SurrealDB")
        .unwrap()
        .1
        .split_once("```toml")
        .unwrap()
        .1
        .split_once("```")
        .unwrap()
        .0;
    let source = &source
        .replace("${SPORE_DB_USER}", "user")
        .replace("${SPORE_DB_PASSWORD}", "pass");
    assert!(source.contains("[runtime.database]"));
    assert!(resolve(source).unwrap().resources.databases.is_empty());
    let app = "[[database]]\nid='main'\nmode='external'\nendpoint='ws://localhost:8000'";
    let config = resolve(&format!("{source}\n{app}")).unwrap();
    assert_eq!(config.resources.databases.len(), 1);
    assert_eq!(config.resources.databases["main"].database, "spore");

    for invalid in [
        "[runtime]\ndatabase='secret-marker'",
        "[runtime.database]",
        "[runtime.database]\nendpoint='ws://u:secret-marker@localhost'",
        "[runtime.database]\nendpoint='ws://localhost'\nusername_env='secret-marker'",
        "[runtime.database]\nendpoint='ws://localhost'\nid='secret-marker'",
        "[runtime.database]\nendpoint='ws://localhost'\nmode='embedded'",
        "[runtime.database]\nendpoint='ws://localhost'\nmetrics=[]",
        "[runtime.database]\nendpoint='ws://localhost'\nretry=[true, 2, '10ms', '1s', 2, false]",
    ] {
        let err = resolve(invalid).err().expect("invalid system database");
        assert!(err.to_string().contains("runtime.database"), "{err}");
        assert!(!format!("{err:?}").contains("secret-marker"));
    }
}

#[tokio::test]
async fn unavailable_system_database_fails_preparation() -> anyhow::Result<()> {
    let address = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    for scheme in ["ws", "http"] {
        let config = resolve(&format!(
            "[runtime.database]\nendpoint='{scheme}://{address}/secret-marker'"
        ))?;
        let (_shutdown, stop) = tokio::sync::watch::channel(false);
        let err = server::Builder::new(config)
            .prepare(stop)
            .await
            .err()
            .expect("unreachable system database");
        assert!(err.to_string().contains("runtime.database"), "{err}");
        assert!(!format!("{err:?}").contains("secret-marker"));
    }
    Ok(())
}

#[test]
fn rejects_invalid_database_declarations_without_echoing_values() {
    let valid = "[[database]]\nid='test'\nmode='external'\nendpoint='ws://localhost:8000'\n";
    for (source, field) in [
        (valid.replace("[[database]]", "[database]"), "[[database]]"),
        (valid.replace("id='test'", ""), "id"),
        (valid.replace("id='test'", "id=123"), "id"),
        (valid.replace("'test'", "'  '"), "id"),
        (valid.repeat(2), "duplicate database 'test'"),
        (valid.replace("mode='external'", ""), "mode"),
        (valid.replace("'external'", "'invalid'"), "mode"),
        (
            valid.replace("endpoint='ws://localhost:8000'", ""),
            "endpoint",
        ),
        (
            valid.replace("ws://localhost:8000", "ftp://secret-marker"),
            "endpoint",
        ),
        (valid.replace("ws://localhost:8000", "ws:///"), "endpoint"),
        (
            valid.replace("ws://localhost:8000", "ws:localhost"),
            "endpoint",
        ),
        (
            valid.replace("ws://localhost:8000", "ws://u:secret-marker@host"),
            "endpoint",
        ),
        (format!("{valid}namespace=' '"), "namespace"),
        (format!("{valid}database=''"), "database"),
        (format!("{valid}path='secret-marker'"), "path"),
        (format!("{valid}password='secret-marker'"), "password"),
        (format!("{valid}username_env='USER'"), "username_env"),
        (format!("{valid}password_env='PASS'"), "password_env"),
        (format!("{valid}username=''\npassword='PASS'"), "username"),
        (
            format!("{valid}username='USER'\npassword_env='bad=secret-marker'"),
            "password_env",
        ),
        (
            format!("{valid}password_env=['secret-marker']"),
            "password_env",
        ),
    ] {
        let err = resolve(&source)
            .err()
            .expect("invalid database declaration");
        assert!(err.to_string().contains(field), "{err}");
        assert!(!format!("{err:?}").contains("secret-marker"));
    }
}

#[test]
fn rejects_invalid_pipe_graphs() {
    let channels = "[[channel]]\nid='a'\ncapacity=0\n[[channel]]\nid='b'\ncapacity=0\n[[channel]]\nid='c'\ncapacity=0\n";
    for (routes, error) in [
        ("src='x'\ndst=['b']", "unknown source 'x'"),
        ("src='a'\ndst=['x']", "unknown destination 'x'"),
        ("src='a'\ndst=[]", "empty dst"),
        ("src='a'\ndst=['b','b']", "duplicate destination 'b'"),
        (
            "src='a'\ndst=['b']\n[[pipe]]\nsrc='a'\ndst=['c']",
            "duplicate pipe source 'a'",
        ),
        ("src='a'\ndst=['a']", "cycle"),
        (
            "src='a'\ndst=['b']\n[[pipe]]\nsrc='b'\ndst=['c']\n[[pipe]]\nsrc='c'\ndst=['a']",
            "cycle",
        ),
    ] {
        let err = resolve(&format!("{channels}[[pipe]]\n{routes}"))
            .err()
            .expect("invalid pipe accepted");
        assert!(err.to_string().contains(error), "{err}");
    }
}

#[tokio::test]
async fn native_readers_cannot_close_a_pipe_destination_and_break_fanout() {
    let builder = server::Builder::new(
        resolve(
            r#"
[[channel]]
id="src"
capacity=1
[[channel]]
id="left"
capacity=1
[[channel]]
id="right"
capacity=1
[[pipe]]
src="src"
dst=["left","right"]
"#,
        )
        .unwrap(),
    );
    let src = builder.runtime.channel_sender("src").unwrap();
    let left = builder.runtime.channel("left").unwrap();
    let right = builder.runtime.channel("right").unwrap();
    assert!(!left.can_close());
    assert_eq!(left.close(), Err(channel::ManagedClose));
    let sender = builder.runtime.channel_sender("left").unwrap();
    let reader = sender.reader().unwrap();
    assert!(Arc::ptr_eq(&left, reader));
    assert_eq!(reader.close(), Err(channel::ManagedClose));
    assert_eq!(reader.close_and_discard(), Err(channel::ManagedClose));
    let message = runtime::Message::default();
    src.try_send(message.clone()).unwrap();
    src.close().unwrap();
    let (_tx, stop) = tokio::sync::watch::channel(false);
    builder.run(stop).await.unwrap();
    for dst in [right, left] {
        assert!(Arc::ptr_eq(&message, &dst.try_recv().unwrap().unwrap()));
        assert_eq!(dst.try_recv(), Err(channel::WaitError::Closed));
        assert_eq!(dst.close(), Err(channel::ManagedClose));
    }
}

#[tokio::test]
async fn native_sources_share_a_routed_destination_without_js() {
    use channel::Operation;
    use runtime::Message;
    use runtime::instance::InstanceId;
    use server::Builder;
    use tokio::sync::watch;

    let config = ["a", "b", "middle", "out", "tail"]
        .map(|id| format!("[[channel]]\nid='{id}'\ncapacity=0\n"))
        .concat()
        + "[[pipe]]\nsrc='a'\ndst=['middle']\n[[pipe]]\nsrc='middle'\ndst=['out']\n[[pipe]]\nsrc='b'\ndst=['out']\n[[pipe]]\nsrc='tail'\ndst=['out']";
    let builder = Builder::new(resolve(&config).unwrap());
    assert!(builder.runtime.channel("a").is_none());
    let a = builder.runtime.channel_sender("a").unwrap();
    let b = builder.runtime.channel_sender("b").unwrap();
    let out = builder.runtime.channel("out").unwrap();
    let direct = builder.runtime.channel_sender("out").unwrap();
    let tail = builder.runtime.channel_sender("tail").unwrap();
    assert!(!direct.can_close());
    assert!(direct.close().is_err());
    let (_stop, signal) = watch::channel(false);
    let owner = InstanceId::next();
    let exchange = async {
        let read = || async {
            match out.recv(owner) {
                Operation::Ready(item) => Ok(item),
                Operation::Pending(reader) => reader.await,
                Operation::Closed => Err(channel::WaitError::Closed),
            }
        };
        let first = Message::default();
        if let Operation::Pending(write) = a.send(owner, first.clone()) {
            write.await.unwrap();
        }
        a.close().unwrap();
        assert!(Arc::ptr_eq(&first, &read().await.unwrap()));

        let Operation::Pending(wait) = out.recv(owner) else {
            panic!("closed too soon")
        };
        direct.try_send(first.clone()).unwrap();
        assert!(Arc::ptr_eq(&first, &wait.await.unwrap()));

        let last = Message::default();
        if let Operation::Pending(write) = b.send(owner, last.clone()) {
            write.await.unwrap();
        }
        b.close().unwrap();
        b.close().unwrap();
        assert!(Arc::ptr_eq(&last, &read().await.unwrap()));
        let Operation::Pending(pending) = direct.send(owner, first.clone()) else {
            panic!("direct write must wait")
        };
        tail.close().unwrap();
        assert_eq!(pending.await, Err(channel::WaitError::Closed));
        assert_eq!(read().await, Err(channel::WaitError::Closed));
        assert!(matches!(
            direct.try_send(first),
            Err(channel::TrySendError::Closed(_))
        ));
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(builder.run(signal), exchange)
    })
    .await
    .unwrap();
    result.unwrap();
    assert!(a.try_send(Message::default()).is_err());
    assert!(b.try_send(Message::default()).is_err());
}

#[test]
fn sdr_declarations_preserve_backend_options_and_audio_constraints() {
    let source = r#"
[[signal-device]]
id="radio"
backend="soapy"
[signal-device.options]
serial="000001"
channel=2
calibrate=true
[[audio-output]]
id="speaker"
[[audio-input]]
id="mic"
device="line"
format="S16"
channels=1
sample_rate='48kHz'
[[channel]]
id="iq"
capacity=1
[[signal-graph]]
id="rx"
[signal-graph.ports]
"signal-device.radio.iq_out"="iq"
"#;
    let config = toml::from_str::<server::config::ConfigFile>(source)
        .unwrap()
        .resolve(std::path::Path::new("."))
        .unwrap();
    let options = &config.resources.signal_devices["radio"].options;
    assert_eq!(options["serial"].as_str(), Some("000001"));
    assert_eq!(options["channel"].as_integer(), Some(2));
    assert_eq!(options["calibrate"].as_bool(), Some(true));
    assert_eq!(config.resources.audio_outputs["speaker"].device, "default");
    assert_eq!(
        config.resources.audio_inputs["mic"].sample_rate_hz,
        Some(48000)
    );
}

#[test]
fn instance_threads_requires_a_positive_integer() {
    assert_eq!(resolve(GROUPS).unwrap().settings.instance_threads, None);
    for value in ["0", "-1", "1.5", "4294967296", "18446744073709551616"] {
        assert!(resolve(&format!("[runtime]\ninstance_threads={value}")).is_err());
    }
    for count in [1, 2, 4] {
        let config =
            resolve(&GROUPS.replace("[runtime]", &format!("[runtime]\ninstance_threads={count}")))
                .unwrap();
        assert_eq!(config.settings.instance_threads.unwrap().get(), count);
        let group = &config.settings.groups["front"];
        assert_eq!((group.scale.min, group.scale.max), (0, 2));
        assert_ne!(group.new_instance().id, group.new_instance().id);
    }
}

#[test]
fn memory_resources_and_agent_bindings_are_checked_before_startup() {
    let source = r#"
        [runtime.database]
        endpoint = "ws://localhost"
        [access]
        mode = "strict"
        [[model]]
        id = "chat"
        engine = "openai-chat"
        model = "Qwen"
        base_url = "https://example.invalid/v1/"
        [[memory]]
        id = "notes"
        [memory.limits]
        max_entries = 5
        max_entry_size = '16B'
        max_storage_size = '128B'
        [memory.extraction]
        model = "chat"
        enabled = true
        conflict = "append"
        triggers = ["task_completed"]
        [memory.extraction.limits]
        max_tokens = 20
        max_concurrent_tasks = 1
        timeout = '100ms'
        [[agent]]
        id = "helper"
        model = "chat"
        instruction = "Help"
        [[agent.access.model]]
        id = "chat"
        actions = ["run"]
        [[agent.access.memory]]
        id = "notes"
        actions = ["read","write"]
        [[agent.memory]]
        id = "notes"
        scope = "user"
        access = "read-write"
        recall = "always"
        max_tokens = 10
        max_entries = 2
    "#;
    let tools = |declaration: &str| {
        let config = resolve(&source.replace(
            "[[agent.access.model]]",
            &format!("{declaration}\n[[agent.access.model]]"),
        ))
        .unwrap();
        config.settings.agents["helper"].tools.clone().unwrap()
    };
    assert_eq!(tools(""), ["memory_list", "memory_get", "memory_search"]);
    assert_eq!(
        tools("tools=['memory_get','request_input']"),
        [
            "memory_get",
            "request_input",
            "memory_list",
            "memory_search"
        ]
    );
    assert!(tools("tools=[]").is_empty());
    let writes = "tools=['memory_save','memory_update','memory_delete','memory_relate']";
    assert_eq!(
        &tools(writes)[..4],
        [
            "memory_save",
            "memory_update",
            "memory_delete",
            "memory_relate"
        ]
    );
    assert_eq!(
        tools(&format!("{writes}\n[agent.permissions]\nread_only=true")),
        tools("")
    );
    assert!(
        !tools(&format!(
            "{writes}\n[agent.permissions]\nallow_destructive=false"
        ))
        .iter()
        .any(|id| id == "memory_delete")
    );
    assert!(
        resolve(
            &source
                .replace("[[agent]]", &format!("[[agent]]\n{writes}"))
                .replace("read-write", "read")
        )
        .is_err()
    );
    for (field, invalid) in [
        (
            "[runtime.database]",
            "[[database]]\nid='db'\nmode='external'",
        ),
        ("[[memory]]", "[[memory]]\nid='notes'\n[[memory]]"),
        ("[[memory]]", "[[memory]]\nid='*'\n[[memory]]"),
        (
            "[[agent.memory]]",
            "[[agent.memory]]\nid='notes'\nscope='shared'\naccess='read'\n[[agent.memory]]",
        ),
        (
            "[[agent.memory]]",
            "[[agent.memory]]\nid='other'\nscope='agent'\naccess='read'\n[[agent.memory]]",
        ),
        (
            "[[agent.access.memory]]",
            "[[agent.access.memory]]\nid='other'\nactions=['read']\n[[agent.access.memory]]",
        ),
        ("\"read\",\"write\"", "\"read\""),
        ("\"read\",\"write\"", "\"read\",\"save\""),
        ("scope = \"user\"", "scope = 'public'"),
        ("access = \"read-write\"", "access = 'write'"),
        ("recall = \"always\"", "recall = 'sometimes'"),
        ("model = \"chat\"", "model = 'missing'"),
        ("max_storage_size = '128B'", "max_storage_size = '8B'"),
        ("max_concurrent_tasks = 1", "max_concurrent_tasks = 0"),
        ("max_entries = 2", "max_entries = 0"),
        ("max_tokens = 10", "max_tokens = -1"),
        ("timeout = '100ms'", "timout_ms = 100"),
    ] {
        assert!(
            resolve(&source.replacen(field, invalid, 1)).is_err(),
            "{invalid}"
        );
    }
}
