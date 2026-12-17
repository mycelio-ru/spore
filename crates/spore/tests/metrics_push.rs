use std::{path::Path, process::Output, time::Duration};

async fn serve(config: &str, configured: bool) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/metrics-push.js");
    std::fs::copy(fixture, dir.path().join("probe.js")).unwrap();
    let source = format!(
        r#"
[logging]
level="info"
{config}
[[metrics]]
id="va"
prefix="va"
const_labels={{board="orin"}}
[[module]]
name="probe"
entrypoint="probe.js"
[[instance]]
id="probe"
module="probe"
[[instance.vars]]
configured={configured}
[[instance.scheduler]]
min=1
max=1
restart={{policy="never"}}
"#
    );
    std::fs::write(dir.path().join("config.toml"), source).unwrap();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_spore"));
    command
        .kill_on_drop(true)
        .current_dir(dir.path())
        .env("SPORE_PUSH_TEST_PASSWORD", "test-only-secret")
        .args(["serve", "--config", "config.toml"]);
    let output = tokio::time::timeout(Duration::from_secs(20), command.output())
        .await
        .unwrap()
        .unwrap();
    for stream in [&output.stdout, &output.stderr] {
        assert!(
            !String::from_utf8_lossy(stream).contains("test-only-secret"),
            "credentials in Spore output"
        );
    }
    output
}

#[tokio::test]
async fn exposes_capabilities_and_reports_missing_configuration() {
    let output = serve("", false).await;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let credentials = r#"[system.metrics.push]
url="http://user:test-only-secret@127.0.0.1:9091""#;
    let output = serve(credentials, false).await;
    assert!(!output.status.success());
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        message.contains(if cfg!(feature = "metrics-push") {
            "without credentials"
        } else {
            "metrics-push"
        }),
        "{message}"
    );
}

#[cfg(feature = "metrics-push")]
mod enabled {
    use super::*;
    use axum::{
        Router,
        body::Bytes,
        http::{HeaderMap, Method, StatusCode, Uri, header},
        routing::any,
    };
    use prometheus::proto::MetricFamily;
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
    };

    #[tokio::test]
    async fn pushes_isolated_groups_and_complete_sources_only() {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let records = received.clone();
        let app = Router::new().fallback(any(
            move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
                let records = records.clone();
                async move {
                    assert!(
                        headers
                            .get(header::AUTHORIZATION)
                            .is_some_and(|h| h == "Basic cHJvYmU6dGVzdC1vbmx5LXNlY3JldA=="),
                        "invalid Basic Auth"
                    );
                    assert_eq!(headers[header::CONTENT_TYPE], prometheus::PROTOBUF_FORMAT);
                    let mut input = protobuf::CodedInputStream::from_bytes(&body);
                    let mut families = BTreeMap::new();
                    while !input.eof().unwrap() {
                        let f = input.read_message::<MetricFamily>().unwrap();
                        assert!(families.insert(f.name().to_owned(), f).is_none());
                    }
                    let path = uri.path().to_owned();
                    records
                        .lock()
                        .unwrap()
                        .push((method.clone(), path.clone(), families));
                    let status = if path.contains("/refused/") {
                        StatusCode::BAD_REQUEST
                    } else if path.contains("/redirect/") {
                        StatusCode::TEMPORARY_REDIRECT
                    } else if path.contains("/created/") {
                        StatusCode::CREATED
                    } else if method == Method::POST {
                        StatusCode::ACCEPTED
                    } else {
                        StatusCode::OK
                    };
                    (
                        status,
                        [(header::LOCATION, "/unexpected")],
                        "test-only-secret",
                    )
                }
            },
        ));
        let listener = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let config = format!(
            r#"[system.metrics.push]
url="http://{addr}/gateway/"
username="probe"
password_env="SPORE_PUSH_TEST_PASSWORD""#
        );
        let output = serve(&config, true).await;
        listener.abort();
        assert!(
            output.status.success(),
            "{} {}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
        let records = received.lock().unwrap();
        let paths = [
            (Method::PUT, "job/probe/spore_registry/system"),
            (Method::PUT, "job/probe/spore_registry/va"),
            (Method::POST, "job/probe/spore_registry/va"),
            (
                Method::PUT,
                "job@base64/am9iL2E/dots@base64/Li4/empty@base64/=/key@base64/0KLQtdGB0YI/path@base64/L2E_YiNj",
            ),
            (Method::POST, "job/probe/spore_registry/va"),
            (Method::PUT, "job/refused/spore_registry/va"),
            (Method::PUT, "job/redirect/spore_registry/va"),
            (Method::PUT, "job/created/spore_registry/va"),
        ];
        assert_eq!(records.len(), paths.len());
        for ((m, p, _), (method, path)) in records.iter().zip(paths) {
            assert_eq!(m, &method);
            assert_eq!(p, &format!("/gateway/metrics/{path}"));
        }
        let families = |i: usize| &records[i].2;
        assert_eq!(
            families(0)["observations_total"].metric[0]
                .get_counter()
                .value(),
            1.0
        );
        assert!(families(0).contains_key("spore_scrape_collector_errors"));
        assert_eq!(
            families(1)["va_observations_total"].metric[0]
                .get_counter()
                .value(),
            2.0
        );
        assert_eq!(families(2).len(), 2);
        assert_eq!(families(1)["va_latest"], families(2)["va_latest"]);
        assert_eq!(families(2)["va_latest"].metric[0].label[0].value(), "orin");
        assert_eq!(families(3).len(), 1);
        assert!(families(3)["observations_total"].metric[0].label.is_empty());
        assert_eq!(families(4).len(), 1);
        assert!(families(4).contains_key("va_latest"));
    }
}
