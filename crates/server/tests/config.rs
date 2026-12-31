use server::config::Config;
use server::config::ModelConfig;
use std::path::Path;

#[test]
fn loads_va_entrypoint_relative_to_the_configuration_file() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/va");
    let config = Config::parse(
        &std::fs::read_to_string(dir.join("config.toml")).unwrap(),
        &dir,
        |key| Some(key.into()),
    )
    .unwrap();
    let server::config::DatabaseMode::Embedded { path } =
        &config.project.resources.databases["vehicles"].mode
    else {
        panic!("expected an embedded VA database");
    };
    assert_eq!(path, &dir.join("data/database"));
    assert_eq!(config.project.resources.models.len(), 4);
    let ModelConfig::OnnxRuntime { path, .. } = &config.project.resources.models["yolo"] else {
        panic!("expected ONNX for yolo");
    };
    assert_eq!(path, &dir.join("../../asset/model/yolo26n.onnx"));
    let group = &config.project.settings.groups["classifier"];
    assert_eq!(group.module.entrypoint, dir.join("src/classifier.js"));
    assert!(group.module.entrypoint.is_file());
    assert_eq!((group.scale.min, group.scale.max), (0, 2));
}

#[test]
fn loads_named_databases_from_the_external_example() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/database/config.toml");
    let config = Config::parse(
        &std::fs::read_to_string(&path).unwrap(),
        path.parent().unwrap(),
        |name| Some(name.into()),
    )
    .unwrap();
    let databases = &config.project.resources.databases;
    assert_eq!(databases.len(), 2);
    assert_eq!(databases["vehicles"].database, "registry");
    assert_eq!(databases["audit"].database, "events");
}

#[test]
fn loads_cpu_and_cuda_inference_examples() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/inference");
    for (file, ids) in [
        ("config.toml", &["double_cpu"][..]),
        ("cuda.toml", &["double_cpu", "double_gpu"][..]),
    ] {
        let config = Config::new(dir.join(file)).unwrap();
        assert_eq!(config.project.resources.models.len(), ids.len());
        for id in ids {
            let ModelConfig::OnnxRuntime { path, .. } = &config.project.resources.models[*id]
            else {
                panic!("expected ONNX for {id}");
            };
            assert_eq!(path, &dir.join("model/double.onnx"));
        }
    }
}

#[test]
fn resolves_all_documented_sections_before_opening_resources() -> anyhow::Result<()> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/config/config.toml");
    let config = Config::parse(
        &std::fs::read_to_string(&path)?,
        path.parent().unwrap(),
        |name| Some(name.into()),
    )?;
    let settings = &config.project.settings;
    let resources = &config.project.resources;
    assert_eq!(
        settings.modules["worker"].entrypoint,
        path.parent().unwrap().join("src/worker.js")
    );
    assert!(settings.groups.contains_key("workers"));
    assert_eq!(settings.pipes["incoming"], ["jobs"]);
    assert!(settings.channels.contains_key("results"));
    assert!(settings.metrics.get("jobs").is_some());
    let operator = settings.access.principal("operator").unwrap();
    assert!(operator.permitted("channel", "jobs", "recv"));
    assert!(operator.permitted("agent", "assistant", "run"));
    assert!(settings.tools.contains_key("lookup"));
    assert!(settings.agents.contains_key("assistant"));
    assert!(settings.http_servers[0].routes["/mcp"].mcp.is_some());
    assert!(resources.http_clients.contains_key("provider"));
    assert!(resources.volumes.contains_key("state"));
    assert!(resources.system_database.is_some());
    assert!(resources.databases.contains_key("catalog"));
    assert!(resources.memories.contains_key("notes"));
    assert_eq!(resources.models.len(), 3);
    assert!(resources.audio_inputs.contains_key("mic"));
    assert!(resources.audio_outputs.contains_key("speaker"));
    assert!(resources.signal_devices.contains_key("radio"));
    assert!(resources.signal_processors.contains_key("nfm"));
    assert!(resources.signal_graphs.contains_key("receiver"));
    Ok(())
}

#[test]
fn interpolates_values_before_validation_without_reparsing_toml() -> anyhow::Result<()> {
    let source = r#"
[logging]
level = "${LEVEL}"
[runtime]
instance_threads = "${N}"
[[module]]
name = "app"
entrypoint = "${SERIAL}.js"
[module.js]
capabilities = "${CAPS}"
[module.js.limits]
max_source_size = "${SIZE}"
execution_timeout = "${N}s"
[[instance]]
id = "app"
module = "app"
[[instance.vars]]
serial = "${SERIAL}"
enabled = "${ENABLED}"
empty = "${EMPTY}"
literal = "$${MISSING}"
nested = ["input/${SERIAL}", "${RAW}"]
[[channel]]
id = "q"
capacity = "${N}"
publish = "${ENABLED}"
[[tool]]
id = "lookup"
mcp = { command = "python3", args = "${ARGS}", tool = "next" }
[[database]]
id = "data"
mode = "external"
endpoint = "ws://${HOST}:8000"
username = "${SERIAL}"
password = "${RAW}"
"#;
    let raw = "test\"\n[[module]]\nname='injected'\n#${MISSING}";
    let config = Config::parse(source, Path::new("."), |name| {
        Some(
            match name {
                "LEVEL" => "info",
                "N" => "2",
                "SERIAL" => "0007",
                "SIZE" => "1Ki",
                "ENABLED" => "true",
                "EMPTY" => "",
                "RAW" => raw,
                "HOST" => "localhost",
                "CAPS" => r#"["channel"]"#,
                "ARGS" => r#"["server.py","0007"]"#,
                _ => return None,
            }
            .into(),
        )
    })?;
    let settings = &config.project.settings;
    assert_eq!(config.logging.level, "info");
    assert_eq!(settings.instance_threads.unwrap().get(), 2);
    assert_eq!(settings.modules.len(), 1);
    let group = &settings.groups["app"];
    assert_eq!(group.js.limits.max_source_size.unwrap().get(), 1024);
    assert_eq!(group.js.limits.execution_timeout.unwrap().as_secs(), 2);
    assert_eq!(group.vars["serial"].as_str(), Some("0007"));
    assert_eq!(group.vars["enabled"].as_str(), Some("true"));
    assert_eq!(group.vars["empty"].as_str(), Some(""));
    assert_eq!(group.vars["literal"].as_str(), Some("${MISSING}"));
    assert_eq!(group.vars["nested"][0].as_str(), Some("input/0007"));
    assert_eq!(group.vars["nested"][1].as_str(), Some(raw));
    assert!(settings.channels["q"].publish);
    assert!(settings.tools.contains_key("lookup"));
    let server::config::DatabaseMode::External {
        auth: Some(auth), ..
    } = &config.project.resources.databases["data"].mode
    else {
        panic!("missing database credentials")
    };
    assert_eq!(auth.username, "0007");
    assert_eq!(auth.password, raw);
    Ok(())
}

#[test]
fn rejects_obsolete_auth_keys_without_expanding_them() {
    for (header, section) in [
        ("[runtime.database]", "runtime.database"),
        ("[[database]]", "database"),
        ("[system.metrics.push]", "system.metrics.push"),
    ] {
        for key in ["username_env", "password_env"] {
            let source = format!("[logging]\n{header}\n{key} = '${{SECRET}}'");
            let err = Config::parse(&source, Path::new("."), |_| panic!("unexpected lookup"))
                .err()
                .expect("obsolete credential key");
            assert_eq!(format!("{err:#}"), format!("unknown field {section}.{key}"));
        }
    }
}

#[test]
fn rejects_missing_variables_bad_types_and_unknown_keys_without_printing_values() {
    for (field, value) in [
        ("[runtime]\ninstance_threads='${VAR}'", None),
        ("[runtime]\ninstance_threads='${VAR}'", Some("")),
        (
            "[runtime]\ninstance_threads='${VAR}'",
            Some("secret-marker"),
        ),
        (
            "[[channel]]\nid='q'\ncapacity=1\npublish='${VAR}'",
            Some("secret-marker"),
        ),
        ("[[instance]]\ntools='${VAR}'", Some("secret-marker")),
        (
            "[[module]]\nname='x'\nentrypoint='x.js'\n[module.js]\ncapabilities='${VAR}'",
            Some(r#"["secret-marker"]"#),
        ),
        (
            "[system.metrics.push]\nurl='http://localhost'\nusername='user'\npassword=12345678",
            None,
        ),
        (
            "[[module]]\nname='x'\nentrypoint='x.js'\n[module.js]\ncapabilities=['${VAR}']",
            Some("secret-marker"),
        ),
        (
            "[system.metrics]\ncollect_timeout='${VAR}'",
            Some("secret-marker"),
        ),
    ] {
        let err = Config::parse(&format!("[logging]\n{field}"), Path::new("."), |_| {
            value.map(String::from)
        })
        .err()
        .expect(field);
        let diagnostic = format!("{err:#?}");
        assert!(!diagnostic.contains("secret-marker"), "{diagnostic}");
        assert!(!diagnostic.contains("12345678"), "{diagnostic}");
        if value.is_none() && field.contains("${VAR}") {
            assert!(diagnostic.contains("VAR"), "{diagnostic}");
        }
    }
}

#[test]
fn units_are_exact_and_bounded_by_the_destination_type() -> anyhow::Result<()> {
    use runtime::module::{duration_ms, size_bytes};
    use signal::processor::frequency_hz;
    for (value, ms) in [
        ("0ms", 0),
        ("1.5s", 1500),
        ("30s", 30000),
        ("1m", 60000),
        ("1h", 3600000),
        ("1d", 86400000),
    ] {
        assert_eq!(duration_ms(value), Some(ms), "{value}");
    }
    for value in ["1", "1us", "0.0001s", "18446744073709551615d"] {
        assert_eq!(duration_ms(value), None, "{value}");
    }
    for (value, bytes) in [
        ("1KB", 1000),
        ("1Ki", 1024),
        ("1KiB", 1024),
        ("2Mi", 2097152),
        ("1GiB", 1073741824),
    ] {
        assert_eq!(size_bytes(value), Some(bytes), "{value}");
    }
    for value in ["100", "1kb", "0.1B", "18446744073709551615GiB"] {
        assert_eq!(size_bytes(value), None);
    }
    for (value, hz) in [
        ("1Hz", 1),
        ("44.1kHz", 44100),
        ("433.5125MHz", 433512500),
        ("2GHz", 2000000000),
    ] {
        assert_eq!(frequency_hz(value), Some(hz), "{value}");
    }
    for value in ["12", "1k", "0.1Hz", "0.0001kHz", "18446744073709551615GHz"] {
        assert_eq!(frequency_hz(value), None, "{value}");
    }
    let parse = |s: &str| Config::parse(&format!("[logging]\n{s}"), Path::new("."), |_| None);
    for declaration in [
        "[system.metrics]\ncollect_timeout_ms=2000",
        "[[audio-output]]\nid='out'\nsample_rate='5GHz'",
        "[[audio-input]]\nid='in'\nsample_rate='0Hz'",
        "[[module]]\nname='app'\nentrypoint='main.js'\n[module.js.limits]\nmax_source_size=1",
        "[[http-client]]\nid='client'\ntimeout=30000",
        "[[http-client]]\nid='client'\nmax_response_size='0B'",
        "[[http-client]]\nid='client'\ntimeout_ms=30000",
    ] {
        assert!(parse(declaration).is_err(), "{declaration}");
    }
    let project = parse("[[audio-input]]\nid='in'\nsample_rate='48kHz'\n[[http-client]]\nid='client'\ntimeout='30s'\nmax_response_size='1Ki'")?.project;
    assert_eq!(
        project.resources.audio_inputs["in"].sample_rate_hz,
        Some(48000)
    );
    assert_eq!(
        project.resources.http_clients["client"].timeout.as_millis(),
        30000
    );
    assert_eq!(
        project.resources.http_clients["client"].max_response_bytes,
        1024
    );
    Ok(())
}

#[test]
fn tool_schema_is_loaded_relative_to_toml_and_validated_offline() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let config = dir.path().join("config.toml");
    let schema = dir.path().join("schema.json");
    let load = |field: &str| -> anyhow::Result<_> {
        std::fs::write(
            &config,
            format!(
                "[logging]\n[runtime]\nmodule_dir='src'\n[[module]]\nname='app'\nentrypoint='app.js'\n[[tool]]\nid='lookup'\nmodule='app'\nhandler='lookup'\n{field}"
            ),
        )?;
        Config::new(config.clone()).map_err(anyhow::Error::from)
    };
    for field in [
        "",
        "input_schema={type='object'}",
        "[tool.input_schema]\ntype='object'",
    ] {
        let error = load(field).err().expect(field);
        assert!(error.to_string().contains("input_schema") && error.to_string().contains("lookup"));
    }
    let field = "input_schema='schema.json'";
    for data in [
        None,
        Some("{"),
        Some("[]"),
        Some(r#"{"$ref":"file:///tmp/schema.json"}"#),
        Some(r#"{"$ref":"https://example.invalid/schema"}"#),
    ] {
        if let Some(data) = data {
            std::fs::write(&schema, data)?;
        }
        let error = load(field).err().expect("invalid schema");
        assert!(
            error.to_string().contains("lookup") && error.to_string().contains("schema.json"),
            "{error:#}"
        );
    }
    let data = serde_json::json!({"type":"object","$defs":{"Item":{"type":"integer"}},"properties":{"x":{"$ref":"#/$defs/Item"}}});
    std::fs::write(schema, data.to_string())?;
    let project = load(field)?.project;
    let tool = &project.settings.tools["lookup"];
    assert_eq!(tool.publication_schema()?, &data);
    assert_eq!(tool.local_definition().unwrap()["inputSchema"], data);
    Ok(())
}
