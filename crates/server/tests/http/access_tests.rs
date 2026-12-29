use super::{start, stop};
use anyhow::Result;
use http::{
    ClientOptions, NamedClient,
    http::{HeaderMap, Method},
    websocket::Message,
};
use server::{Builder, config::ConfigFile};
use std::{path::Path, time::Duration};
use tokio::sync::watch;

const SOURCE: &str = r#"
[access]
mode="strict"
[[model]]
id="chat"
engine="openai-chat"
model="Qwen"
base_url="https://example.invalid/v1/"
[[agent]]
id="helper"
model="chat"
instruction="Reply briefly"
[[agent.access.model]]
id="chat"
actions=["run"]
[[agent.expose]]
http_server="app"
path="/rpc"
public_url="https://example.invalid/rpc"
clients=[{principal="alice",token="one"},{principal="bob",token="two"}]
[[channel]]
id="a"
capacity=1
publish=true
[[channel]]
id="b"
capacity=1
publish=true
[[role]]
id="operator"
[[role.agent]]
id="helper"
actions=["view","run","manage"]
[[role.channel]]
id="a"
actions=["send","recv"]
[[role.channel]]
id="b"
actions=["send","recv"]
[[principal]]
id="alice"
roles=["operator"]
[[principal.access.model]]
id="chat"
actions=["view"]
[[principal]]
id="bob"
roles=["operator"]
[[module]]
name="routes"
entrypoint="http-access.js"
[[http-server]]
id="app"
listen="127.0.0.1:0"
module="routes"
[[http-server.endpoint]]
method="GET"
path="/tasks"
handler="exchange"
clients=[{principal="alice",token="one"},{principal="bob",token="two"}]
[[http-server.websocket]]
path="/tasks"
handler="session"
clients=[{principal="alice",token="socket"}]
[[http-server.endpoint]]
method="POST"
path="/tasks"
handler="publicRoute"
"#;

fn client(token: &str) -> Result<NamedClient> {
    let mut options = ClientOptions::default();
    options
        .headers
        .insert("authorization", format!("Bearer {token}").parse()?);
    options.build().map_err(anyhow::Error::from)
}

async fn check(url: &str, access: &runtime::AccessManager) -> Result<()> {
    let anonymous = ClientOptions::default().build()?;
    let alice = client("one")?;
    let bob = client("two")?;
    let socket = client("socket")?;
    let mut duplicate = HeaderMap::new();
    duplicate.append("authorization", "Bearer one".parse()?);
    duplicate.append("authorization", "Bearer two".parse()?);
    for (caller, method, headers) in [
        (&anonymous, Method::GET, HeaderMap::new()),
        (&socket, Method::HEAD, HeaderMap::new()),
        (&anonymous, Method::GET, duplicate),
    ] {
        let response = caller.request(method, url, &[], headers, None).await?;
        assert_eq!(response.status(), 401);
        assert_eq!(response.headers()["www-authenticate"], "Bearer");
    }
    let public = alice
        .request(Method::POST, url, &[], HeaderMap::new(), None)
        .await?;
    assert_eq!(public.body(), b"anonymous/Bearer one");

    let (a, b) = tokio::try_join!(
        alice.request(Method::GET, url, &[], HeaderMap::new(), None),
        bob.request(Method::GET, url, &[], HeaderMap::new(), None)
    )?;
    assert_eq!(a.status(), 200);
    assert_eq!(b.status(), 200);
    assert_ne!(a.body(), b.body());

    let (_owner, signal) = watch::channel(());
    assert!(alice.connect_websocket(url, signal.clone()).await.is_err());
    let session = socket.connect_websocket(url, signal).await?;
    session.send(Message::Text("read".into())).await?;
    let expected = format!("principal:alice/{}", std::str::from_utf8(a.body())?);
    assert_eq!(session.recv().await?, Some(Message::Text(expected.into())));

    assert_eq!(session.recv().await?, Some(Message::Text("paused".into())));
    assert!(access.revoke("principal:alice", "agent:helper", "run")?);
    session.send(Message::Text("resume".into())).await?;

    // Both subscriptions must wake even if the draft never receives another event.
    let Some(Message::Text(draft)) = session.recv().await? else {
        anyhow::bail!("missing draft");
    };
    let endpoint = url.replace("/tasks", "/rpc");
    let payload = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"SubscribeToTask",
        "params":{"id":draft.as_str()}})
    .to_string();
    let mut headers = HeaderMap::new();
    headers.insert("a2a-version", "1.0".parse()?);
    let response = alice
        .request_stream(
            Method::POST,
            &endpoint,
            &[],
            headers.clone(),
            Some((payload.clone().into(), "application/json")),
        )
        .await?;
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let mut stream = response.into_body();
    let mut initial = Vec::new();
    while !initial.ends_with(b"\n\n") {
        initial.extend_from_slice(&stream.chunk().await?.expect("initial snapshot"));
    }
    assert!(std::str::from_utf8(&initial)?.contains(draft.as_str()));
    assert!(access.revoke("principal:alice", "agent:helper", "view")?);
    assert!(!access.revoke("principal:alice", "agent:helper", "view")?);
    assert_eq!(session.recv().await?, Some(Message::Text("revoked".into())));
    assert!(stream.chunk().await?.is_none());
    for (client, status) in [(&alice, 403), (&bob, 200)] {
        let reply = client
            .request(
                Method::POST,
                &endpoint,
                &[],
                headers.clone(),
                Some((payload.clone().into(), "application/json")),
            )
            .await?;
        assert_eq!(reply.status(), status);
        if status == 200 {
            let rpc: serde_json::Value = serde_json::from_slice(reply.body())?;
            assert_eq!(rpc["error"]["code"], -32001);
        }
    }
    Ok(())
}

#[tokio::test]
async fn http_and_websocket_keep_principals_across_await_and_isolate_dialogs() -> Result<()> {
    let config = toml::from_str::<ConfigFile>(SOURCE)?.resolve(Path::new("tests/fixtures"))?;
    let servers = config.settings.http_servers.clone();
    let (tx, signal) = watch::channel(false);
    let builder = Builder::new(config).prepare(signal.clone()).await?;
    let servers = start(&servers, builder.dispatcher(), builder.volumes()).await?;
    let url = format!("http://{}/tasks", servers[0].local_addr());
    let access = builder.access_manager();
    let work = async {
        let result = check(&url, &access).await;
        tx.send_replace(true);
        result
    };
    let (run, result) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(builder.run(signal), work)
    })
    .await?;
    stop(servers).await?;
    run?;
    result
}
