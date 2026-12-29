#![cfg(unix)]
use std::{net::SocketAddr, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    time::timeout,
};

const WAIT: Duration = Duration::from_secs(8);

const HTTP_DOC: &str = include_str!("../../../docs/ai/http.md");

fn code_block<'a>(source: &'a str, start: &str) -> &'a str {
    let (_, block) = source
        .split_once(start)
        .unwrap_or_else(|| panic!("missing example {start:?}"));
    block.split_once("```").expect("unclosed example").0
}

fn spawn(dir: &Path, config: &str) -> Child {
    std::fs::write(
        dir.join("config.toml"),
        format!("[logging]\nlevel='info'\n{config}"),
    )
    .unwrap();
    serve_project(dir)
}

fn serve_project(dir: &Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_spore"))
        .current_dir(dir)
        .args(["serve", "--config", "config.toml"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

async fn stop(mut child: Child) {
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().unwrap().to_string()])
            .status()
            .await
            .unwrap()
            .success()
    );
    assert!(
        timeout(WAIT, child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

fn declaration(id: &str, addr: SocketAddr) -> String {
    format!("[[http-server]]\nid='{id}'\nlisten='{addr}'\n")
}

async fn response(addr: SocketAddr, method: &str, path: &str, headers: &str, body: &str) -> String {
    timeout(WAIT, async {
        let mut socket = TcpStream::connect(addr).await.unwrap();
        socket.write_all(format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{headers}\r\n{body}").as_bytes()).await.unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).await.unwrap();
        response
    }).await.unwrap()
}

#[tokio::test]
async fn listeners_serve_until_sigint_with_or_without_background_instances() {
    for background in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("app.js"),
            "export function read() { return {body: 'ok'}; } export function ws() {}",
        )
        .unwrap();
        let a = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let b = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (first, second) = (a.local_addr().unwrap(), b.local_addr().unwrap());
        let mut config = String::from("[[module]]\nname='app'\nentrypoint='app.js'\n");
        if background {
            config.push_str("[[instance]]\nid='once'\nmodule='app'\n");
        }
        config.push_str("[[volume]]\nid='ui'\npath='.'\nread_only=true\n");
        config.push_str(&declaration("first", first));
        config.push_str("module='app'\n[[http-server.endpoint]]\nmethod='GET'\npath='/item/{id}'\nhandler='read'\nmax_request_size='2B'\ntimeout='200ms'\n[[http-server.websocket]]\npath='/item/{name}'\nhandler='ws'\n");
        config.push_str(&declaration("second", second));
        config.push_str("[[http-server.openapi]]\nenabled=true\npath='/docs/'\nformat=['json']\n");
        config.push_str("[[http-server.static]]\npath='/ui/'\nvolume='ui'\n");
        drop((a, b));
        let mut child = spawn(dir.path(), &config);
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        timeout(WAIT, async {
            let mut listeners = 0;
            let mut completed = !background;
            while listeners != 2 || !completed {
                let line = lines
                    .next_line()
                    .await
                    .unwrap()
                    .expect("server exited during startup");
                if line.contains("Serving application HTTP") {
                    listeners += 1;
                }
                completed |= line.contains("Instance completed");
            }
        })
        .await
        .unwrap();
        for (addr, method, path, headers, body, status) in [
            (first, "GET", "/item/1", "", "", 200),
            (first, "POST", "/item/1", "", "", 405),
            (first, "GET", "/openapi.json", "", "", 404),
            (second, "GET", "/item/1", "", "", 404),
            (second, "GET", "/docs/openapi.json", "", "", 200),
            (second, "GET", "/docs/openapi.yaml", "", "", 404),
            (second, "GET", "/openapi.json", "", "", 404),
            (second, "GET", "/ui/assets", "", "", 404),
            (second, "HEAD", "/ui/", "", "", 404),
            (second, "POST", "/ui/assets", "", "", 405),
            (second, "GET", "/uix", "", "", 404),
            (first, "GET", "/item/2", "Content-Length: 3\r\n", "abc", 413),
            (
                first,
                "GET",
                "/item/2",
                "Transfer-Encoding: chunked\r\n",
                "3\r\nabc\r\n0\r\n\r\n",
                413,
            ),
            (
                first,
                "GET",
                "/item/2",
                "Upgrade: websocket\r\nContent-Length: 3\r\n",
                "abc",
                400,
            ),
            (
                first,
                "GET",
                "/item/2",
                "Connection: Upgrade\r\nUpgrade: websocket\r\nContent-Length: 3\r\n",
                "abc",
                400,
            ),
        ] {
            let result = response(addr, method, path, headers, body).await;
            assert!(
                result.starts_with(&format!("HTTP/1.1 {status} ")),
                "{method} {path}: {result}"
            );
            if status == 405 {
                assert!(result.to_lowercase().contains("allow: get,head"));
            }
            if path == "/docs/openapi.json" {
                let (_, body) = result.split_once("\r\n\r\n").unwrap();
                assert_eq!(
                    serde_json::from_str::<serde_json::Value>(body).unwrap(),
                    serde_json::json!({"openapi":"3.1.1","info":{"title":"second","version":"unversioned"},"paths":{}})
                );
            }
        }
        let mut stalled = TcpStream::connect(first).await.unwrap();
        stalled.write_all(b"GET /item/1 HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n1\r\nx\r\n").await.unwrap();
        let mut reply = Vec::new();
        timeout(Duration::from_secs(2), stalled.read_to_end(&mut reply))
            .await
            .expect("route used the server timeout")
            .unwrap();
        assert!(reply.is_empty());
        assert!(
            Command::new("kill")
                .args(["-INT", &child.id().unwrap().to_string()])
                .status()
                .await
                .unwrap()
                .success()
        );
        assert!(
            timeout(WAIT, child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
        for addr in [first, second] {
            TcpListener::bind(addr).await.unwrap();
        }
    }
}

#[tokio::test]
async fn second_bind_failure_releases_app_and_metrics_ports_and_skips_instances() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("main.js"),
        "console.log('ran background instance')",
    )
    .unwrap();
    let a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let b = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let metrics = a.local_addr().unwrap();
    let first = b.local_addr().unwrap();
    let config = format!(
        "[system.metrics]\nenabled=true\nlisten='{metrics}'\n[[module]]\nname='app'\nentrypoint='main.js'\n[[instance]]\nid='once'\nmodule='app'\n{}{}",
        declaration("first", first),
        declaration("second", metrics)
    );
    drop((a, b));
    let out = timeout(WAIT, spawn(dir.path(), &config).wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(
        error.contains("second") && error.contains(&metrics.to_string()),
        "{error}"
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains("ran background instance"));
    TcpListener::bind(first).await.unwrap();
    TcpListener::bind(metrics).await.unwrap();
    let mut child = spawn(dir.path(), "[[http-client]]\nid='only'");
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    line(&mut lines, "Runtime idle").await;
    stop(child).await;
}

async fn line(lines: &mut tokio::io::Lines<impl tokio::io::AsyncBufRead + Unpin>, marker: &str) {
    timeout(WAIT, async {
        while let Some(text) = lines.next_line().await.unwrap() {
            if text.contains(marker) {
                return;
            }
        }
        panic!("child exited before {marker}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn verifies_callable_exports_before_accepting_requests() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("app.js"), "export const value = 42;").unwrap();
    for handler in ["missing", "value"] {
        let config = format!(
            "[[module]]\nname='app'\nentrypoint='app.js'\n[[http-server]]\nid='api'\nlisten='127.0.0.1:0'\nmodule='app'\n[[http-server.endpoint]]\nmethod='POST'\npath='/echo'\nhandler='{handler}'"
        );
        let out = timeout(WAIT, spawn(dir.path(), &config).wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(!out.status.success());
        let diagnostic = String::from_utf8_lossy(&out.stderr);
        for part in ["api", "app", "POST", "/echo", handler, "not callable"] {
            assert!(diagnostic.contains(part), "{diagnostic}");
        }
        assert!(!String::from_utf8_lossy(&out.stdout).contains("Serving application HTTP"));
    }
}

#[tokio::test]
async fn calls_isolated_js_handlers_and_cancels_pending_work() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("handlers.js"),
        include_str!("fixtures/http/handlers.js"),
    )
    .unwrap();
    std::fs::write(dir.path().join("app.js"), "export * from './handlers.js';").unwrap();
    let file: Vec<u8> = (0..100_000).map(|i| i as u8).collect();
    std::fs::write(dir.path().join("payload.bin"), &file).unwrap();
    let a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let m = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = a.local_addr().unwrap();
    let metrics = m.local_addr().unwrap();
    let mut config = format!(
        "[system.metrics]\nenabled=true\nlisten='{metrics}'\n[[module]]\nname='routes'\nentrypoint='app.js'\n[[volume]]\nid='files'\npath='.'\nread_only=true\n"
    );
    for id in ["join", "hold", "late"] {
        config += &format!("[[channel]]\nid='{id}'\npublish=true\ncapacity=1\n");
    }
    config += "[[channel]]\nid='calls'\npublish=true\ncapacity=8\n";
    config += "[[channel]]\nid='private'\ncapacity=1\n";
    config += &declaration("api", addr);
    config += "module='routes'\nmax_in_flight=2\n";
    for (method, path, handler, ms) in [
        ("POST", "/echo/{label}", "echo", 5000),
        ("POST", "/response/{mode}", "respond", 3000),
        ("GET", "/wait/{tag}", "waitForMessage", 5000),
        ("GET", "/expire/{tag}", "waitForMessage", 350),
        ("GET", "/busy", "busy", 450),
        ("GET", "/microtasks", "microtasks", 450),
        ("GET", "/inspect", "inspect", 2000),
    ] {
        config += &format!(
            "[[http-server.endpoint]]\nmethod='{method}'\npath='{path}'\nhandler='{handler}'\ntimeout='{ms}ms'\n"
        );
    }
    drop((a, m));
    let mut child = spawn(dir.path(), &config);
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    line(&mut lines, "Serving application HTTP").await;
    let client = http::client(WAIT).unwrap();
    let base = format!("http://{addr}");
    let query = "tag=a&tag=&tag=b";
    let echo = |label: &str, body: &'static str| {
        client
            .post(format!("{base}/echo/{label}?{query}"))
            .header("X-Probe", "a")
            .header("X-Probe", "b")
            .body(body)
            .send()
    };
    for first in ["%66irst", "fail"] {
        let (one, two) = tokio::join!(echo(first, "1"), echo("second", "2"));
        for (res, label, n) in [(one.unwrap(), first, 1), (two.unwrap(), "second", 2)] {
            if label == "fail" {
                assert_eq!(res.status(), 500);
                continue;
            }
            assert_eq!(res.status(), 201);
            assert_eq!(
                res.headers().get_all("x-reply").iter().collect::<Vec<_>>(),
                ["one", "two"]
            );
            let body: serde_json::Value =
                serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
            assert_eq!(
                body,
                serde_json::json!({"calls":1,"label":if n==1 {"first"}else{"second"},"value":n,
                "method":"POST","path":format!("/echo/{label}"),"raw":query,"tags":["a","","b"],"first":"a",
                "fields":[["tag","a"],["tag",""],["tag","b"]],"headers":["a","b"],"firstHeader":"a"})
            );
        }
    }
    let post = |mode: &str, data: Vec<u8>| {
        client
            .post(format!("{base}/response/{mode}"))
            .body(data)
            .send()
    };
    for (mode, raw, status) in [
        ("json", "bad", 400),
        ("after", "bad", 400),
        ("own", "", 500),
        ("missing", "", 500),
        ("both", "", 500),
        ("length", "", 500),
        ("duplicate", "", 500),
        ("newline", "", 500),
        ("invalid", "", 500),
        ("empty", "", 204),
        ("private", "", 403),
    ] {
        let reply = post(mode, raw.as_bytes().to_vec()).await.unwrap();
        assert_eq!(reply.status(), status, "{mode}");
    }
    assert_eq!(post("text", vec![255]).await.unwrap().status(), 400);
    for (mode, data, want, ty) in [
        (
            "text",
            "ёж".as_bytes().to_vec(),
            "ёж".as_bytes().to_vec(),
            "text/plain; charset=utf-8",
        ),
        (
            "json",
            b"null".to_vec(),
            b"null".to_vec(),
            "application/json",
        ),
        (
            "caught",
            vec![],
            b"true".to_vec(),
            "text/plain; charset=utf-8",
        ),
        (
            "bytes",
            vec![0, 255, 1],
            vec![0, 255, 1],
            "application/octet-stream",
        ),
        (
            "view",
            vec![9, 255, 0, 8],
            vec![255, 0],
            "application/octet-stream",
        ),
        ("file", vec![], file, "application/octet-stream"),
    ] {
        let res = post(mode, data).await.unwrap();
        assert_eq!(res.status(), 200, "{mode}");
        assert_eq!(res.headers()["content-type"], ty);
        assert_eq!(res.bytes().await.unwrap().as_ref(), want);
    }
    let mut socket = TcpStream::connect(addr).await.unwrap();
    socket
        .write_all(b"GET /wait/disconnect HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    line(&mut lines, "waiting for disconnect").await;
    drop(socket);
    let inspect = || async {
        let reply = client.get(format!("{base}/inspect")).send().await.unwrap();
        assert_eq!(reply.status(), 200);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&reply.bytes().await.unwrap()).unwrap(),
            serde_json::json!({"calls":1,"released":true,"late":false})
        );
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    inspect().await;
    let expire = client.get(format!("{base}/expire/deadline")).send().await;
    assert!(expire.is_err());
    inspect().await;
    let busy = client.get(format!("{base}/busy")).send();
    let probe = async {
        line(&mut lines, "busy entered").await;
        let reply = client
            .get(format!("http://{metrics}/metrics"))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200);
    };
    let (result, ()) = timeout(Duration::from_millis(1500), async {
        tokio::join!(busy, probe)
    })
    .await
    .expect("busy JS blocked the transport");
    assert!(result.is_err());
    inspect().await;
    assert!(
        client
            .get(format!("{base}/microtasks"))
            .send()
            .await
            .is_err()
    );
    inspect().await;
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().unwrap().to_string()])
            .status()
            .await
            .unwrap()
            .success()
    );
    assert!(
        timeout(WAIT, child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

#[path = "http_servers/clients.rs"]
mod clients;

#[path = "http_servers/files.rs"]
mod files;

#[path = "http_servers/openapi.rs"]
mod openapi;

#[path = "http_servers/websocket.rs"]
mod websocket;

#[path = "http_servers/project.rs"]
mod project;
