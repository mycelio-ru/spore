use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::{
    WebSocketStream, client_async,
    tungstenite::{
        Error, Message,
        protocol::frame::{
            Frame,
            coding::{Data, OpCode},
        },
    },
};

async fn connect(addr: SocketAddr, id: &str) -> Result<WebSocketStream<TcpStream>, Error> {
    let stream = TcpStream::connect(addr).await.unwrap();
    client_async(format!("ws://{addr}/events/{id}"), stream)
        .await
        .map(|(socket, _)| socket)
}

async fn read(socket: &mut WebSocketStream<TcpStream>) -> Message {
    timeout(WAIT, socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}

fn fragment(data: &'static [u8], kind: Data, last: bool) -> Message {
    Message::Frame(Frame::message(data, OpCode::Data(kind), last))
}

#[tokio::test]
async fn websocket_sessions_share_the_http_listener_and_survive_its_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let b = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (api, metrics) = (a.local_addr().unwrap(), b.local_addr().unwrap());
    std::fs::write(
        dir.path().join("routes.js"),
        include_str!("../fixtures/http/websocket.js"),
    )
    .unwrap();
    std::fs::write(dir.path().join("probe.js"), r#"
        const client = HttpClient.get("api");
        const ws = await client.connectWebSocket("js");
        let oversized = false;
        try { await ws.send(new Uint8Array(17)); } catch (e) { oversized = /exceeds/.test(String(e)); }
        if (!oversized) throw Error("client message limit");
        await ws.send("ёж");
        if ((await ws.recv()) !== "ёж") throw Error("text echo");
        await ws.send(new Uint8Array([9, 255, 0, 7]).subarray(1,3));
        const bytes = await ws.recv();
        if (!(bytes instanceof Bytes) || bytes.toUint8Array().join() !== "255,0") throw Error("binary echo");
        await ws.send(bytes);
        if ((await ws.recv()).toUint8Array().join() !== "255,0") throw Error("Bytes echo");
        await ws.close();
        if (await ws.recv() !== null) throw Error("expected EOF");
        const once = await client.connectWebSocket("once");
        await once.send("end");
        if ((await once.recv()) !== "end" || (await once.recv()) !== null) throw Error("callback close");
        await once.close();
        console.log("WebSocket JS checks passed");
    "#).unwrap();
    let config = format!(
        r#"
[system.metrics]
enabled=true
listen="{metrics}"
[[module]]
name="routes"
entrypoint="routes.js"
[[module]]
name="probe"
entrypoint="probe.js"
[[http-server]]
id="app"
module="routes"
listen="{api}"
max_in_flight=1
timeout='400ms'
[[http-server.endpoint]]
method="GET"
path="/events/{{name}}"
handler="http"
[[http-server.websocket]]
path="/events/{{id}}"
handler="events"
max_sessions=1
max_message_size='16B'
[[http-client]]
id="api"
base_url="http://{api}/events/"
max_response_size='16B'
headers={{X-Project="test",Origin="https://admin.example"}}
timeout='400ms'
[[instance]]
id="probe"
module="probe"
"#
    );
    drop((a, b));
    let mut child = spawn(dir.path(), &config);
    let mut logs = BufReader::new(child.stdout.take().unwrap()).lines();
    line(&mut logs, "WebSocket JS checks passed").await;
    let Err(Error::Http(denied)) = connect(api, "denied").await else {
        panic!("expected refusal")
    };
    assert_eq!(denied.status(), 403);
    assert_eq!(denied.body().as_deref(), Some(b"declined".as_slice()));
    let upgrade = "Connection: Upgrade\r\nUpgrade: websocket\r\n";
    for (version, key, status) in [
        ("12", "dGhlIHNhbXBsZSBub25jZQ==", 426),
        ("13", "invalid", 400),
    ] {
        let headers =
            format!("{upgrade}Sec-WebSocket-Version: {version}\r\nSec-WebSocket-Key: {key}\r\n");
        let rejected = response(api, "GET", "/events/handshake", &headers, "").await;
        assert!(rejected.starts_with(&format!("HTTP/1.1 {status} ")));
        if status == 426 {
            assert!(
                rejected
                    .to_ascii_lowercase()
                    .contains("sec-websocket-version: 13")
            );
        }
    }
    let stalled = timeout(WAIT, connect(api, "stall")).await.unwrap();
    assert!(matches!(stalled, Err(Error::Protocol(_) | Error::Io(_))));
    let mut socket = connect(api, "held").await.unwrap();
    let Err(Error::Http(full)) = connect(api, "second").await else {
        panic!("expected quota")
    };
    assert_eq!(full.status(), 503);
    tokio::time::sleep(Duration::from_millis(650)).await;
    let (http, metrics_result) = tokio::join!(
        response(api, "GET", "/events/ordinary", "", ""),
        response(metrics, "GET", "/metrics", "", "")
    );
    assert!(http.ends_with("ordinary"));
    assert!(metrics_result.starts_with("HTTP/1.1 200 "));
    socket
        .send(fragment(b"frag", Data::Text, false))
        .await
        .unwrap();
    socket
        .send(Message::Ping(b"probe".as_slice().into()))
        .await
        .unwrap();
    assert_eq!(
        read(&mut socket).await,
        Message::Pong(b"probe".as_slice().into())
    );
    socket
        .send(fragment(b"mented", Data::Continue, true))
        .await
        .unwrap();
    assert_eq!(read(&mut socket).await, Message::text("fragmented"));
    socket.close(None).await.unwrap();
    assert!(matches!(read(&mut socket).await, Message::Close(_)));
    line(&mut logs, "peer closed held").await;

    let mut too_big = connect(api, "limit").await.unwrap();
    too_big
        .send(fragment(b"123456789", Data::Binary, false))
        .await
        .unwrap();
    too_big
        .send(fragment(b"12345678", Data::Continue, true))
        .await
        .unwrap();
    let Message::Close(Some(frame)) = read(&mut too_big).await else {
        panic!("expected size limit close");
    };
    assert_eq!(u16::from(frame.code), 1009);
    line(&mut logs, "socket rejected limit").await;
    let broken = connect(api, "broken").await.unwrap();
    drop(broken);
    line(&mut logs, "socket rejected broken").await;
    let mut active = connect(api, "shutdown").await.unwrap();
    let ((), _) = tokio::join!(stop(child), async {
        assert!(matches!(read(&mut active).await, Message::Close(_)));
        let _ = active.flush().await;
    });
    TcpListener::bind(api).await.unwrap();
}
