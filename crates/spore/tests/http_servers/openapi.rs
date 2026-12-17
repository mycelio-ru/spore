use super::*;
use serde_json::Value;
use std::fs;

#[tokio::test]
async fn serves_the_documented_specification_without_calling_js() {
    let project = tempfile::tempdir().unwrap();
    let dir = project.path();
    for subdir in ["src", "admin/dist", "reports"] {
        fs::create_dir_all(dir.join(subdir)).unwrap();
    }
    let module = r#"
        async function called() {
            await Volume.get("probe").get("called").write(new Uint8Array([1]));
            return {status: 204};
        }
        export {called as echo, called as downloadReport, called as health};
    "#;
    for file in ["operator.js", "diagnostics.js"] {
        fs::write(dir.join("src").join(file), module).unwrap();
    }
    let a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let b = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (operator, diagnostics) = (a.local_addr().unwrap(), b.local_addr().unwrap());
    let config = code_block(HTTP_DOC, "```toml\n")
        .split_once("\n\n")
        .unwrap()
        .1
        .replace("127.0.0.1:8080", &operator.to_string())
        .replace("127.0.0.1:8081", &diagnostics.to_string())
        .replace("127.0.0.1:9091", "127.0.0.1:0")
        + "\n[[volume]]\nid='probe'\npath='reports'\n";
    drop((a, b));
    let mut child = spawn(dir, &config);
    let mut logs = BufReader::new(child.stdout.as_mut().unwrap()).lines();
    for _ in 0..2 {
        line(&mut logs, "Serving application HTTP").await;
    }
    let client = spore_http::client(WAIT).unwrap();
    let expected: Value = yaml_serde::from_str(code_block(HTTP_DOC, "```yaml\n")).unwrap();
    for (ext, mime) in [("json", "application/json"), ("yaml", "application/yaml")] {
        let url = format!("http://{operator}/openapi.{ext}");
        let res = client.get(&url).send().await.unwrap();
        assert_eq!(res.status(), 200);
        assert_eq!(res.headers()["content-type"], mime);
        let bytes = res.bytes().await.unwrap();
        let spec: Value = match ext {
            "json" => serde_json::from_slice(&bytes).unwrap(),
            _ => yaml_serde::from_slice(&bytes).unwrap(),
        };
        assert_eq!(spec, expected);

        let head = client.head(&url).send().await.unwrap();
        assert_eq!(head.status(), 200);
        assert_eq!(head.headers()["content-type"], mime);
        assert_eq!(
            head.headers()["content-length"].to_str().unwrap(),
            bytes.len().to_string()
        );
        assert!(head.bytes().await.unwrap().is_empty());
        assert_eq!(
            client
                .get(format!("http://{diagnostics}/openapi.{ext}"))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
    }
    let marker = dir.join("reports/called");
    assert!(!marker.exists());
    assert_eq!(
        client
            .get(format!("http://{diagnostics}/health"))
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    assert_eq!(fs::read(marker).unwrap(), [1]);
    stop(child).await;
}
