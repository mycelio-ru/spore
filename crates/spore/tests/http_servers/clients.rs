use super::*;
use axum::{
    Router,
    body::Bytes,
    extract::ConnectInfo,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use std::sync::{Arc, Mutex};
use tokio_rustls::{TlsAcceptor, rustls};

async fn upstream(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    match uri.path() {
        "/peer" => peer.port().to_string().into_response(),
        "/bytes" => body.into_response(),
        "/failure" => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        "/redirect" => (StatusCode::FOUND, [(header::LOCATION, "/peer")]).into_response(),
        "/v1/echo" | "/echo" => {
            let tags: Vec<_> = headers
                .get_all("x-tag")
                .iter()
                .map(|h| h.to_str().unwrap())
                .collect();
            let data = serde_json::json!({"path":uri.to_string(), "method":method.as_str(), "tags":tags,
                "type": headers.get(header::CONTENT_TYPE).map(|h| h.to_str().unwrap()), "text":std::str::from_utf8(&body).unwrap()});
            let mut response = (StatusCode::ACCEPTED, data.to_string()).into_response();
            response
                .headers_mut()
                .append("x-repeat", "one".parse().unwrap());
            response
                .headers_mut()
                .append("x-repeat", "two".parse().unwrap());
            response
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn edge_cases(socket: TcpListener, calls: Arc<Mutex<Vec<String>>>) {
    while let Ok((stream, _)) = socket.accept().await {
        let calls = calls.clone();
        tokio::spawn(async move {
            let mut socket = BufReader::new(stream);
            let mut request = String::new();
            socket.read_line(&mut request).await.unwrap();
            let mut header = String::new();
            loop {
                header.clear();
                if socket.read_line(&mut header).await.unwrap() == 0 || header == "\r\n" {
                    break;
                }
            }
            if request.starts_with("POST /commit ") {
                let mut body = [0; 8];
                socket.read_exact(&mut body).await.unwrap();
                assert_eq!(&body, b"accepted");
                calls.lock().unwrap().push(request);
                return; // The peer accepted the command and closed without sending a status.
            }
            let chunks = request.starts_with("GET /chunks ");
            calls.lock().unwrap().push(request);
            let socket = socket.get_mut();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n")
                .await
                .unwrap();
            if chunks {
                socket.write_all(b"2\r\ncd\r\n0\r\n\r\n").await.unwrap();
            } else {
                tokio::time::sleep(WAIT).await;
            }
        });
    }
}

#[tokio::test]
async fn named_clients_in_background_and_route_instances() {
    let mock = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = mock.local_addr().unwrap();
    let router = Router::new()
        .fallback(upstream)
        .into_make_service_with_connect_info::<SocketAddr>();
    let upstream = tokio::spawn(async move { axum::serve(mock, router).await.unwrap() });

    let edge = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let edge_addr = edge.local_addr().unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let edges = tokio::spawn(edge_cases(edge, calls.clone()));

    let tls = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tls_addr = tls.local_addr().unwrap();
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let tls_config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.cert.der().clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
    )
    .unwrap();
    let handshake = tokio::spawn(async move {
        for _ in 0..2 {
            let (socket, _) = tls.accept().await.unwrap();
            TlsAcceptor::from(Arc::new(tls_config.clone()))
                .accept(socket)
                .await
                .err()
                .expect("untrusted certificate was accepted");
        }
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = listener.local_addr().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("client.js"),
        include_str!("../fixtures/http/client.js"),
    )
    .unwrap();
    std::fs::write(dir.path().join("upload.txt"), "file contents").unwrap();
    std::fs::write(
        dir.path().join("relay.js"),
        r#"
        const api = HttpClient.get("api");
        export async function peer() { return {body:(await api.request("/peer")).body}; }
        export async function decode() { return {json:(await api.request("/missing")).json()}; }
    "#,
    )
    .unwrap();
    let config = format!(
        r#"
[[http-client]]
id="api"
base_url="http://{origin}/v1/"
headers=[["x-tag","a"],["X-Tag","b"]]
[[http-client]]
id="other"
base_url="http://{origin}/"
headers={{x-tag="other",Content-Type="text/custom"}}
[[http-client]]
id="free"
[[http-client]]
id="small"
base_url="http://{edge_addr}/"
timeout='500ms'
max_response_size='3B'
[[http-client]]
id="local"
base_url="http://{local}/"
[[volume]]
id="data"
path="."
read_only=true
[[module]]
name="relay"
entrypoint="relay.js"
[[http-server]]
id="relay"
listen="{local}"
module="relay"
[[http-server.endpoint]]
method="GET"
path="/peer"
handler="peer"
[[http-server.endpoint]]
method="GET"
path="/decode"
handler="decode"
[[module]]
name="probe"
entrypoint="client.js"
[[instance]]
id="probe"
module="probe"
[[instance.vars]]
origin="http://{origin}"
edge="http://{edge_addr}"
tls="https://{tls_addr}/"
"#
    );
    drop(listener);
    let mut child = spawn(dir.path(), &config);
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    timeout(WAIT * 3, async {
        while let Some(line) = lines.next_line().await.unwrap() {
            if line.contains("client checks") {
                assert!(line.contains("client checks passed"), "{line}");
                return;
            }
        }
        let output = child.stderr.take().unwrap();
        let mut diagnostic = String::new();
        BufReader::new(output)
            .read_to_string(&mut diagnostic)
            .await
            .unwrap();
        panic!("probe exited: {diagnostic}");
    })
    .await
    .unwrap();
    timeout(WAIT, handshake).await.unwrap().unwrap();
    assert_eq!(
        calls.lock().unwrap().as_slice(),
        [
            "GET /chunks HTTP/1.1\r\n",
            "GET /timeout HTTP/1.1\r\n",
            "POST /commit HTTP/1.1\r\n"
        ]
    );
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
    upstream.abort();
    edges.abort();
}
