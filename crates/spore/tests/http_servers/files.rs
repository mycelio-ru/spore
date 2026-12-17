use super::*;
use std::{fs, os::unix::fs::symlink};

async fn site(dir: &Path, config: &str) -> (Child, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let mut child = spawn(dir, &config.replace("$listen", &addr.to_string()));
    let mut logs = BufReader::new(child.stdout.as_mut().unwrap()).lines();
    line(&mut logs, "Serving application HTTP").await;
    (child, addr)
}

#[tokio::test]
async fn publishes_an_admin_site_without_js() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().join("admin/dist");
    let vendor = project.path().join("vendor");
    fs::create_dir_all(root.join("assets/vendor")).unwrap();
    fs::create_dir(&vendor).unwrap();
    let html = r#"<link rel="stylesheet" href="assets/app.css"><script type="module" src="assets/app.js"></script>"#;
    for (name, data) in [
        ("index.html", html),
        ("assets/app.js", "export const title = 'admin';"),
        ("assets/app.css", "body { color: navy }"),
        ("assets/index.html", "asset catalog"),
        ("assets/a + b.txt", "spaces and plus"),
        ("health", "ready"),
        ("assets/vendor/home.html", "parent volume"),
        ("assets/vendor-old", "sibling"),
    ] {
        fs::write(root.join(name), data).unwrap();
    }
    fs::write(vendor.join("home.html"), "vendor volume").unwrap();
    fs::write(project.path().join("private.txt"), "outside").unwrap();
    symlink(project.path().join("private.txt"), root.join("link")).unwrap();
    symlink(project.path(), root.join("linked-directory")).unwrap();

    let (child, addr) = site(
        project.path(),
        r#"
[[volume]]
id="admin-ui"
path="./admin/dist"
read_only=true
[[volume]]
id="vendor"
path="./vendor"
read_only=true
[[http-server]]
id="site"
listen="$listen"
[[http-server.static]]
path="/admin/"
volume="admin-ui"
fallback="index.html"
[[http-server.static]]
path="/admin/assets/vendor"
volume="vendor"
index="home.html"
[[http-server.static]]
path="/preview"
volume="admin-ui"
index="preview.html"
fallback="index.html"
"#,
    )
    .await;

    let client = spore_http::client(WAIT).unwrap();
    let base = format!("http://{addr}");
    for (path, ty, data) in [
        ("/admin/", "text/html", html),
        (
            "/admin/assets/app.js",
            "text/javascript",
            "export const title = 'admin';",
        ),
        ("/admin/assets/app.css", "text/css", "body { color: navy }"),
        (
            "/admin/assets/a%20+%20b.txt",
            "text/plain",
            "spaces and plus",
        ),
        ("/admin/health", "application/octet-stream", "ready"),
        ("/admin/assets/", "text/html", "asset catalog"),
        ("/admin/assets/vendor/", "text/html", "vendor volume"),
        (
            "/admin/assets/vendor-old",
            "application/octet-stream",
            "sibling",
        ),
    ] {
        let url = format!("{base}{path}");
        for method in [
            spore_http::http::Method::GET,
            spore_http::http::Method::HEAD,
        ] {
            let response = client
                .request(method.clone(), &url)
                .header("Accept", "text/html")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200, "{method} {path}");
            assert_eq!(response.headers()["content-type"], ty, "{path}");
            assert_eq!(response.headers()["content-length"], data.len().to_string());
            assert_eq!(
                response.text().await.unwrap(),
                if method == spore_http::http::Method::HEAD {
                    ""
                } else {
                    data
                }
            );
        }
    }
    for path in ["/admin", "/admin/assets", "/admin/assets/vendor"] {
        let res = client
            .get(format!("{base}{path}?view=a%20b"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 308);
        assert_eq!(res.headers()["location"], format!("{path}/?view=a%20b"));
    }
    for (path, accept, status) in [
        (
            "/admin/settings",
            "application/xhtml+xml, text/html;q=0.8",
            200,
        ),
        ("/admin/settings", "application/json", 404),
        ("/preview/", "text/html", 200),
        ("/preview/", "application/json", 404),
        (
            "/admin/settings",
            r#"application/json;profile="a,text/html,b""#,
            404,
        ),
        ("/admin/settings", "*/*", 404),
        ("/admin/settings", "text/html;q=0, */*", 404),
        ("/admin/assets/missing.js", "text/html", 404),
        ("/admin/assets/vendor/missing", "text/html", 404),
        ("/administrator/settings", "text/html", 404),
        ("/admin/link", "text/html", 404),
        ("/admin/linked-directory/private.txt", "text/html", 404),
    ] {
        let res = client
            .get(format!("{base}{path}"))
            .header("Accept", accept)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), status, "{path} {accept}");
        if path == "/admin/settings" {
            assert_eq!(res.headers()["vary"], "Accept");
        }
        if status == 200 {
            assert_eq!(res.headers()["content-type"], "text/html");
            assert_eq!(res.text().await.unwrap(), html);
        }
    }
    for invalid in [
        "/admin/%2e%2e/private.txt",
        "/admin/assets%2Fapp.js",
        "/admin/%00",
        "/admin/%ff",
        "/admin/%zz",
        "/admin//app.js",
    ] {
        let reply = response(addr, "GET", invalid, "Accept: text/html\r\n", "").await;
        assert!(reply.starts_with("HTTP/1.1 404 "), "{invalid}: {reply}");
    }
    stop(child).await;
}

#[tokio::test]
async fn static_and_js_downloads_keep_the_file_open_across_atomic_replacement() {
    let project = tempfile::tempdir().unwrap();
    let public = project.path().join("public");
    fs::create_dir(&public).unwrap();
    const SIZE: usize = 12 * 1024 * 1024;
    fs::write(public.join("payload.bin"), vec![b'a'; SIZE]).unwrap();
    fs::write(public.join("index.html"), "root").unwrap();
    fs::write(public.join("download"), "shadowed").unwrap();
    fs::write(public.join("openapi.json"), "shadowed").unwrap();
    fs::write(
        project.path().join("download.js"),
        r#"
        export function download() { return {body: Volume.get("files").get("payload.bin")}; }
        export function acknowledge() { return {status: 204}; }
    "#,
    )
    .unwrap();
    let (child, addr) = site(
        project.path(),
        r#"
[[volume]]
id="files"
path="./public"
read_only=true
[[module]]
name="downloads"
entrypoint="download.js"
[[http-server]]
id="files"
listen="$listen"
module="downloads"
[[http-server.endpoint]]
method="GET"
path="/download"
handler="download"
[[http-server.endpoint]]
method="POST"
path="/openapi.json"
handler="acknowledge"
[[http-server.websocket]]
path="/openapi.json"
handler="acknowledge"
[[http-server.static]]
path="/"
volume="files"
[[http-server.openapi]]
enabled=true
format=["json"]
"#,
    )
    .await;
    let client = spore_http::client(WAIT).unwrap();
    let base = format!("http://{addr}");
    assert_eq!(
        client
            .get(format!("{base}/"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "root"
    );
    assert_eq!(
        client
            .post(format!("{base}/download"))
            .send()
            .await
            .unwrap()
            .status(),
        405
    );
    let spec = client
        .get(format!("{base}/openapi.json"))
        .send()
        .await
        .unwrap();
    assert_eq!(spec.status(), 200);
    let spec: serde_json::Value = serde_json::from_slice(&spec.bytes().await.unwrap()).unwrap();
    assert!(spec["paths"]["/download"]["get"].is_object());
    let shared = spec["paths"]["/openapi.json"].as_object().unwrap();
    assert_eq!(shared.len(), 1);
    assert!(shared.contains_key("post"));
    let post = client
        .post(format!("{base}/openapi.json"))
        .send()
        .await
        .unwrap();
    assert_eq!(post.status(), 204);
    let upgrade = response(
        addr,
        "GET",
        "/openapi.json",
        "Connection: Upgrade\r\nUpgrade: websocket\r\n",
        "",
    )
    .await;
    assert!(upgrade.starts_with("HTTP/1.1 400 "));

    let urls = [format!("{base}/payload.bin"), format!("{base}/download")];
    let mut downloads = Vec::new();
    for url in &urls {
        let mut res = client.get(url).send().await.unwrap();
        assert_eq!(res.status(), 200);
        assert_eq!(res.content_length(), Some(SIZE as u64));
        let first = res.chunk().await.unwrap().unwrap();
        assert!(first.len() < SIZE && first.iter().all(|&b| b == b'a'));
        downloads.push((res, first.len()));
    }
    fs::write(public.join("replacement"), b"new version").unwrap();
    fs::rename(public.join("replacement"), public.join("payload.bin")).unwrap();
    for url in &urls {
        assert_eq!(
            client.get(url).send().await.unwrap().text().await.unwrap(),
            "new version"
        );
    }
    for (mut res, mut size) in downloads {
        while let Some(chunk) = res.chunk().await.unwrap() {
            assert!(chunk.iter().all(|&b| b == b'a'));
            size += chunk.len();
        }
        assert_eq!(size, SIZE);
    }
    stop(child).await;
}
