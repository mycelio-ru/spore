use super::*;
use serde_json::Value;
use std::{fs, io::ErrorKind};

const SERVER: &str = include_str!("../../../../docs/modules/network/http-server.md");
const CLIENT: &str = include_str!("../../../../docs/modules/network/http-client.md");
const WEBSOCKET: &str = include_str!("../../../../docs/modules/network/websocket.md");
const REPORT: &[u8] = b"%PDF-1.4\n%\xff\xfe\n%%EOF\n";
const PAGE: &str = "<!doctype html><title>Operator</title>";

fn write_project(dir: &Path, operator: SocketAddr, diagnostics: SocketAddr, metrics: SocketAddr) {
    for subdir in ["src", "admin/dist", "reports"] {
        fs::create_dir_all(dir.join(subdir)).unwrap();
    }
    let routes = [
        code_block(SERVER, "```js\n// operator.js\n"),
        code_block(WEBSOCKET, "```js\n// events.js\n"),
    ]
    .join("\n");
    fs::write(dir.join("src/operator.js"), routes).unwrap();
    fs::write(
        dir.join("src/client.js"),
        code_block(CLIENT, "```js\n// client.js\n"),
    )
    .unwrap();
    fs::write(
        dir.join("src/diagnostics.js"),
        code_block(HTTP_DOC, "```js\n// diagnostics.js\n"),
    )
    .unwrap();
    fs::write(dir.join("reports/latest.pdf"), REPORT).unwrap();
    fs::write(dir.join("admin/dist/index.html"), PAGE).unwrap();
    fs::write(
        dir.join("src/probe.js"),
        include_str!("../fixtures/http/project-client.js"),
    )
    .unwrap();

    let mut config: toml::Table = code_block(HTTP_DOC, "```toml\n").parse().unwrap();
    let ws: toml::Table = code_block(WEBSOCKET, "```toml\n").parse().unwrap();
    config["http-server"][0]
        .as_table_mut()
        .unwrap()
        .insert("websocket".into(), ws["http-server"]["websocket"].clone());
    config["http-server"][0]["listen"] = operator.to_string().into();
    config["http-server"][1]["listen"] = diagnostics.to_string().into();
    config["system"]["metrics"]["listen"] = metrics.to_string().into();
    config["http-client"][0]["base_url"] = format!("http://{operator}/").into();
    let config = toml::to_string(&config).unwrap()
        + "\n[[module]]\nname='probe'\nentrypoint='probe.js'\n[[instance]]\nid='probe'\nmodule='probe'\n";
    fs::write(dir.join("config.toml"), config).unwrap();
}

async fn start_project(dir: &Path) -> Child {
    let mut child = serve_project(dir);
    let mut logs = BufReader::new(child.stdout.as_mut().unwrap()).lines();
    line(&mut logs, "project client checks passed").await;
    child
}

async fn assert_metrics(operator: SocketAddr, metrics: SocketAddr) {
    let scrape = response(metrics, "GET", "/metrics", "Accept: text/plain\r\n", "").await;
    assert!(scrape.starts_with("HTTP/1.1 200 "), "{scrape}");
    assert!(scrape.contains("spore_scrape_collector_errors"));
    let absent = response(operator, "GET", "/metrics", "", "").await;
    assert!(absent.starts_with("HTTP/1.1 404 "), "{absent}");
}

#[tokio::test]
async fn documented_project_serves_stops_and_recovers_on_the_same_ports() {
    // Opt in to the literal example ports for acceptance on an idle machine.
    let [app_port, diag_port, metrics_port] =
        if std::env::var("SPORE_TEST_HTTP_EXAMPLE_PORTS").as_deref() == Ok("1") {
            [8080, 8081, 9091]
        } else {
            [0; 3]
        };
    let (a, b, m) = tokio::try_join!(
        TcpListener::bind(("127.0.0.1", app_port)),
        TcpListener::bind(("127.0.0.1", diag_port)),
        TcpListener::bind(("127.0.0.1", metrics_port)),
    )
    .unwrap();
    let (operator, diagnostics, metrics) = (
        a.local_addr().unwrap(),
        b.local_addr().unwrap(),
        m.local_addr().unwrap(),
    );
    let dir = tempfile::tempdir().unwrap();
    write_project(dir.path(), operator, diagnostics, metrics);
    drop((a, b, m));

    let child = start_project(dir.path()).await;
    let client = http::client(WAIT).unwrap();
    let base = format!("http://{operator}");
    let file = client
        .get(format!("{base}/reports/latest"))
        .send()
        .await
        .unwrap();
    assert_eq!(file.status(), 200);
    assert_eq!(file.headers()["content-type"], "application/pdf");
    assert_eq!(
        file.headers()["content-disposition"],
        "attachment; filename=\"latest.pdf\""
    );
    assert_eq!(file.bytes().await.unwrap().as_ref(), REPORT);
    let html = client.get(format!("{base}/admin/")).send().await.unwrap();
    assert_eq!(html.status(), 200);
    assert_eq!(html.headers()["content-type"], "text/html");
    assert_eq!(html.text().await.unwrap(), PAGE);
    let expected: Value = yaml_serde::from_str(code_block(HTTP_DOC, "```yaml\n")).unwrap();
    for format in ["json", "yaml"] {
        let res = client
            .get(format!("{base}/openapi.{format}"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let body = res.bytes().await.unwrap();
        let spec: Value = if format == "json" {
            serde_json::from_slice(&body).unwrap()
        } else {
            yaml_serde::from_slice(&body).unwrap()
        };
        assert_eq!(spec, expected);
    }
    assert_metrics(operator, metrics).await;

    // 100 Continue proves Spore accepted the request and is waiting for its body.
    let mut pending = TcpStream::connect(operator).await.unwrap();
    pending.write_all(b"POST /echo/pending HTTP/1.1\r\nHost: localhost\r\nContent-Length: 8\r\nExpect: 100-continue\r\n\r\n").await.unwrap();
    let mut interim = [0; b"HTTP/1.1 100 Continue\r\n\r\n".len()];
    timeout(WAIT, pending.read_exact(&mut interim))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&interim, b"HTTP/1.1 100 Continue\r\n\r\n");
    let shutdown = async {
        tokio::join!(stop(child), async {
            // The listeners must close while a slow request can still be draining.
            timeout(Duration::from_secs(1), async {
                for addr in [operator, diagnostics, metrics] {
                    loop {
                        match TcpStream::connect(addr).await {
                            Ok(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                            Err(err) if err.kind() == ErrorKind::ConnectionRefused => break,
                            Err(err) => panic!("connect to {addr}: {err}"),
                        }
                    }
                }
            })
            .await
            .expect("listeners still accept after SIGINT");
            assert_eq!(pending.read(&mut [0]).await.unwrap(), 0);
        });
    };
    // The documented /echo timeout is 2 s; the server default is 10 s.
    timeout(Duration::from_secs(5), shutdown)
        .await
        .expect("shutdown exceeded the route deadline and scheduling margin");

    let occupied = TcpListener::bind(diagnostics).await.unwrap();
    let failed = timeout(WAIT, serve_project(dir.path()).wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(!failed.status.success());
    let error = String::from_utf8_lossy(&failed.stderr);
    assert!(
        error.contains("diagnostics") && error.contains(&diagnostics.to_string()),
        "{error}"
    );
    for addr in [operator, metrics] {
        TcpListener::bind(addr).await.unwrap();
    }
    drop(occupied);

    let child = start_project(dir.path()).await;
    let health = response(diagnostics, "GET", "/health", "", "").await;
    assert!(
        health.starts_with("HTTP/1.1 200 ") && health.ends_with("ok\n"),
        "{health}"
    );
    assert_metrics(operator, metrics).await;
    stop(child).await;
}
