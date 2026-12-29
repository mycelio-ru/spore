use super::{start, stop};
use anyhow::Result;
use http::{
    ClientOptions, NamedClient,
    http::{HeaderMap, Method},
};
use serde_json::{Value, json};
use server::{Builder, config::ConfigFile};
use std::{path::Path, time::Duration};
use tokio::sync::watch;

const SOURCE: &str = concat!(
    r#"
[access]
mode="strict"
[[http-server]]
id="public"
listen="127.0.0.1:8080"
[[channel]]
id="ready"
capacity=1
publish=true
[[channel]]
id="done"
capacity=0
publish=true
[[module]]
name="functions"
entrypoint="mcp.js"
[[module]]
name="state"
entrypoint="mcp-counter.js"
[module.js]
capabilities=["channel"]
[[instance]]
id="cache"
module="state"
[[instance.access.channel]]
id="ready"
actions=["send"]
[[instance.access.channel]]
id="done"
actions=["recv"]
[[instance.scheduler]]
min=1
max=1
restart={policy="never"}

[[tool]]
id="echo"
module="functions"
handler="echo"
context=["call_id","task_id","emit","read_artifact"]
annotations={read_only=true}
input_schema='"#,
    env!("CARGO_MANIFEST_DIR"),
    r#"/tests/fixtures/schemas/value-required.json'
[[tool]]
id="counter"
instance="cache"
handler="next"
input_schema='"#,
    env!("CARGO_MANIFEST_DIR"),
    r#"/tests/fixtures/schemas/object.json'
[[tool]]
id="hidden"
instance="cache"
handler="next"
input_schema='"#,
    env!("CARGO_MANIFEST_DIR"),
    r#"/tests/fixtures/schemas/object.json'
[[tool]]
id="confirm"
instance="cache"
handler="next"
approval="always"
input_schema='"#,
    env!("CARGO_MANIFEST_DIR"),
    r#"/tests/fixtures/schemas/object.json'

[[principal]]
id="writer"
[[principal.access.tool]]
id="echo"
actions=["view","call"]
[[principal.access.tool]]
id="counter"
actions=["view","call"]
[[principal.access.tool]]
id="hidden"
actions=["view","call"]
[[principal.access.tool]]
id="confirm"
actions=["view","call"]
[[principal]]
id="reader"
[[principal.access.tool]]
id="echo"
actions=["view","call"]
[[principal.access.tool]]
id="counter"
actions=["call"]

[[mcp]]
id="tools"
http_server="public"
path="/mcp"
tools=["echo","counter","confirm"]
clients=[{principal="reader",token="read"},{principal="writer",token="write"}]
"#
);

fn config(source: &str) -> Result<server::config::Project> {
    toml::from_str::<ConfigFile>(source)?
        .resolve(Path::new("tests/fixtures"))
        .map_err(anyhow::Error::from)
}

#[test]
fn rejects_broken_mcp_publications() -> Result<()> {
    config(SOURCE)?;
    let openapi = SOURCE.replace("[[mcp]]", "[[http-server.openapi]]\nenabled=true\n[[mcp]]");
    config(&openapi)?;
    assert!(config(&openapi.replace("/mcp", "/openapi.json")).is_err());
    for (from, to) in [
        ("http_server=\"public\"", "http_server='missing'"),
        ("path=\"/mcp\"", "path='/{id}'"),
        ("value-required.json", "mirrored.json"),
        ("value-required.json", "scalar.json"),
        ("token=\"read\"", "token='write'"),
        ("principal=\"reader\"", "principal='unknown'"),
        ("\"counter\",\"confirm\"", "'echo'"),
        ("\"counter\",\"confirm\"", "'request_input'"),
    ] {
        assert!(config(&SOURCE.replace(from, to)).is_err(), "{to}");
    }
    let (_, extra) = SOURCE.split_once("[[mcp]]").unwrap();
    let another = format!("{SOURCE}\n[[mcp]]{}", extra.replace("/mcp", "/other"));
    assert!(config(&another).is_err());
    let different = another.replacen("id=\"tools\"", "id='another'", 1);
    config(&different)?;
    assert!(config(&different.replace("/other", "/mcp")).is_err());
    Ok(())
}

async fn rpc(
    client: &NamedClient,
    url: &str,
    token: &str,
    method: &str,
    mut params: Value,
    overrides: &[(&'static str, &str)],
) -> Result<(u16, Value)> {
    let mut headers = HeaderMap::new();
    headers.insert("authorization", format!("Bearer {token}").parse()?);
    headers.insert("accept", "application/json, text/event-stream".parse()?);
    headers.insert("mcp-method", method.parse()?);
    headers.insert("mcp-protocol-version", "2026-07-28".parse()?);
    if let Some(name) = params["name"].as_str() {
        headers.insert("mcp-name", name.parse()?);
    }
    for &(key, value) in overrides {
        headers.insert(key, value.parse()?);
    }
    params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion":headers["mcp-protocol-version"].to_str()?,
        "io.modelcontextprotocol/clientCapabilities":{},"callId":"forged","taskId":"forged"});
    let body = json!({"jsonrpc":"2.0","id":13,"method":method,"params":params}).to_string();
    let reply = client
        .request(
            Method::POST,
            url,
            &[],
            headers,
            Some((body.into(), "application/json")),
        )
        .await?;
    let status = reply.status().as_u16();
    let data = if reply.body().is_empty() {
        Value::Null
    } else {
        let v: Value = serde_json::from_slice(reply.body())?;
        assert_eq!(v["id"], 13);
        assert!(!v.to_string().contains("private"));
        v
    };
    Ok((status, data))
}

async fn exchange(url: &str) -> Result<()> {
    let client = ClientOptions::default().build()?;
    let list = |token| rpc(&client, url, token, "tools/list", json!({}), &[]);
    assert_eq!(list("bad").await?.0, 401);
    let discovery = rpc(&client, url, "read", "server/discover", json!({}), &[])
        .await?
        .1;
    assert_eq!(discovery["result"]["capabilities"]["tools"], json!({}));
    let (status, missing) = rpc(&client, url, "read", "unknown", json!({}), &[]).await?;
    assert_eq!(
        (status, missing["error"]["code"].clone()),
        (404, json!(-32601))
    );
    let tools = list("read").await?.1["result"]["tools"].clone();
    assert_eq!(tools.as_array().unwrap().len(), 1);
    assert_eq!(tools[0]["name"], "echo");
    assert_eq!(tools[0]["annotations"]["readOnlyHint"], true);
    let schema: Value =
        serde_json::from_str(include_str!("../fixtures/schemas/value-required.json"))?;
    assert_eq!(tools[0]["inputSchema"], schema);
    assert!(tools[0].get("handler").is_none());
    assert_eq!(
        list("write").await?.1["result"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    for (key, value, status, code) in [
        ("origin", "https://example.invalid", 403, 0),
        ("mcp-method", "tools/list", 400, -32020),
        ("mcp-name", "echo", 400, -32020),
        ("mcp-param-value", "unexpected", 400, -32020),
        ("mcp-protocol-version", "1900-01-01", 400, -32022),
    ] {
        let (actual, reply) = rpc(
            &client,
            url,
            "write",
            "tools/call",
            json!({"name":"counter"}),
            &[(key, value)],
        )
        .await?;
        assert_eq!(actual, status);
        if code != 0 {
            assert_eq!(reply["error"]["code"], code);
        }
    }
    let call = |token, name: &str, args: Value| {
        rpc(
            &client,
            url,
            token,
            "tools/call",
            json!({"name":name,"arguments":args}),
            &[],
        )
    };
    for (token, name) in [
        ("read", "counter"),
        ("write", "hidden"),
        ("write", "unknown"),
    ] {
        assert_eq!(
            call(token, name, json!({})).await?.1["error"]["code"],
            -32602
        );
    }
    for (name, args, code) in [
        ("echo", json!({}), "TOOL_INVALID_ARGUMENTS"),
        ("echo", json!({"value":"fail"}), "TOOL_EXECUTION_FAILED"),
        ("confirm", json!({}), "TOOL_ACCESS_DENIED"),
    ] {
        let (status, reply) = call("write", name, args).await?;
        assert_eq!(status, 200);
        assert_eq!(reply["result"]["isError"], true);
        assert_eq!(reply["result"]["content"][0]["text"], code);
    }
    let args = json!({"value":"hello"});
    let reply = rpc(
        &client,
        url,
        "read",
        "tools/call",
        json!({"name":"echo","arguments":args}),
        &[("mcp-name", "=?base64?ZWNobw==?=")],
    )
    .await?
    .1;
    assert_eq!(reply["result"]["structuredContent"], args, "{reply}");
    for n in 1..=2 {
        let reply = call("write", "counter", json!({})).await?.1;
        assert_eq!(reply["result"]["structuredContent"], n, "{reply}");
    }
    Ok(())
}

#[tokio::test]
async fn authenticated_mcp_without_agent() -> Result<()> {
    let addr = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await?
        .local_addr()?;
    let cfg = config(&SOURCE.replace("127.0.0.1:8080", &addr.to_string()))?;
    let servers = cfg.settings.http_servers.clone();
    let (tx, mut signal) = watch::channel(false);
    let builder = Builder::new(cfg);
    let ready = builder.runtime.channel("ready").unwrap();
    let prepared = builder.prepare(signal.clone()).await?;
    let servers = start(&servers, prepared.dispatcher(), prepared.volumes()).await?;
    let run = Box::pin(prepared.run(signal.clone()));
    let work = async {
        assert!(ready.wait_readable(&mut signal).await);
        let result = async {
            exchange(&format!("http://{addr}/mcp")).await?;
            run_client(&CLIENT.replace("127.0.0.1:8080", &addr.to_string())).await
        }
        .await;
        tx.send_replace(true);
        result
    };
    let (run, result) =
        tokio::time::timeout(Duration::from_secs(8), async { tokio::join!(run, work) }).await?;
    stop(servers).await?;
    run?;
    result
}

const CLIENT: &str = r#"
[access]
mode="strict"
[[http-client]]
id="api"
base_url="http://127.0.0.1:8080/"
headers={Authorization="Bearer write"}
[[tool]]
id="lookup"
description="Local override"
http_client="api"
mcp={url="mcp",tool="echo"}
[[tool]]
id="next"
http_client="api"
mcp={url="mcp",tool="counter"}
[[tool]]
id="absent"
http_client="api"
mcp={url="mcp",tool="hidden"}
[[tool]]
id="denied"
mcp={url="https://invalid.invalid/mcp",tool="other"}
[[channel]]
id="done"
capacity=1
publish=true
[[module]]
name="client"
entrypoint="mcp-client.js"
[[instance]]
id="client"
module="client"
tools=["lookup","next","absent","denied"]
[[instance.access.channel]]
id="done"
actions=["send"]
[[instance.access.tool]]
id="lookup"
actions=["view","call"]
[[instance.access.tool]]
id="next"
actions=["call"]
[[instance.access.tool]]
id="absent"
actions=["call"]
[[instance.access.tool]]
id="denied"
actions=["view"]
[[instance.scheduler]]
min=1
max=1
restart={policy="never"}
"#;

#[test]
fn rejects_broken_mcp_imports() -> Result<()> {
    config(CLIENT)?;
    for (from, to) in [
        ("http_client=\"api\"", "http_client='missing'"),
        ("http_client=\"api\"", ""),
        ("url=\"mcp\"", "url='//example.com/mcp'"),
        ("url=\"mcp\"", "url='/path#fragment'"),
        ("url=\"mcp\"", "url='https://user:pass@example.com'"),
        ("tool=\"echo\"", "tool=''"),
        (
            "http_client=\"api\"",
            "context=['task_id']\nhttp_client='api'",
        ),
        (
            "http_client=\"api\"",
            "input_schema={type='object'}\nhttp_client='api'",
        ),
        ("https://invalid.invalid", "http://invalid.invalid"),
        ("Authorization=", "Mcp-Method="),
    ] {
        assert!(config(&CLIENT.replace(from, to)).is_err(), "{to}");
    }
    Ok(())
}

async fn run_client(source: &str) -> Result<()> {
    let builder = Builder::new(config(source)?);
    let done = builder.runtime.channel("done").unwrap();
    let (tx, mut stop) = watch::channel(false);
    let run = Box::pin(builder.run(stop.clone()));
    let signal = async {
        assert!(done.wait_readable(&mut stop).await);
        tx.send_replace(true);
    };
    let (result, ()) = tokio::join!(run, signal);
    result.map_err(anyhow::Error::from)
}

#[tokio::test]
async fn agent_discovers_remote_schema_before_generation() -> Result<()> {
    use http::{Router, Server, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let rpc = post(move |headers: HeaderMap, body: String| {
        let index = count.fetch_add(1, Ordering::SeqCst);
        async move {
            let rpc: Value = serde_json::from_str(&body).unwrap();
            let params = &rpc["params"];
            assert_eq!(headers["mcp-method"], rpc["method"].as_str().unwrap());
            assert_eq!(
                params["_meta"],
                json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}})
            );
            let (id, output) = match index {
                0 => {
                    assert_eq!(rpc["method"], "tools/list");
                    assert!(params.get("cursor").is_none());
                    (
                        rpc["id"].clone(),
                        json!({"tools":[{"name":"unrelated","inputSchema":{"type":"object"}}],"nextCursor":"page2"}),
                    )
                }
                1 => {
                    assert_eq!(params["cursor"], "page2");
                    (
                        rpc["id"].clone(),
                        json!({"tools":[{"name":"fetch","description":"Remote lookup","outputSchema":{"type":"string"},"inputSchema":{"type":"object","required":["value"],"properties":{"value":{"type":"string","x-mcp-header":"Key"}}}}]}),
                    )
                }
                2..=4 => {
                    let value = ["A", "lost", "invalid"][index - 2];
                    assert_eq!(rpc["method"], "tools/call");
                    assert_eq!(headers["mcp-name"], "fetch");
                    assert_eq!(headers["mcp-param-key"], value);
                    assert_eq!(params["arguments"], json!({"value":value}));
                    let id = if index != 3 {
                        rpc["id"].clone()
                    } else {
                        json!("mismatched")
                    };
                    let value = if index == 4 {
                        json!(123)
                    } else {
                        json!("available")
                    };
                    (
                        id,
                        json!({"structuredContent":value,"content":[{"type":"text","text":"fallback"}]}),
                    )
                }
                _ => panic!("extra MCP request"),
            };
            let mut reply = json!({"id":id,"jsonrpc":"2.0","result":output});
            reply["result"]["resultType"] = "complete".into();
            let notice = json!({"jsonrpc":"2.0","method":"notifications/progress","params":{}});
            (
                [("content-type", "text/event-stream")],
                format!("data: {notice}\n\ndata: {reply}\n\n"),
            )
        }
    });
    let model = post(|body: String| async move {
        let body: Value = serde_json::from_str(&body).unwrap();
        let tools = body["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        let function = &tools[0]["function"];
        assert_eq!(function["name"], "lookup");
        assert_eq!(function["parameters"]["required"], json!(["value"]));
        assert_eq!(function["description"], "Remote lookup");
        let messages = body["messages"].as_array().unwrap();
        let choice = if messages.len() == 2 {
            json!({"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[
                {"id":"one","type":"function","function":{"name":"lookup","arguments":r#"{"value":"A"}"#}}]}})
        } else {
            assert!(
                messages.last().unwrap()["content"]
                    .as_str()
                    .unwrap()
                    .contains("available")
            );
            json!({"finish_reason":"stop","message":{"role":"assistant","content":"ok"}})
        };
        json!({"choices":[choice]}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new()
            .route("/mcp", rpc)
            .route("/v1/chat/completions", model),
        Default::default(),
    )
    .await?;
    let source = r#"
[[model]]
id="chat"
model="mock"
engine="openai-chat"
base_url="http://ADDRESS/v1/"
[[tool]]
id="lookup"
mcp={url="http://ADDRESS/mcp",tool="fetch"}
[[agent]]
id="assistant"
instruction="check"
model="chat"
tools=["lookup"]
[[channel]]
id="done"
capacity=1
publish=true
[[module]]
name="client"
entrypoint="mcp-agent.js"
[[instance]]
id="client"
module="client"
tools=["lookup"]
[[instance.scheduler]]
min=1
max=1
restart={policy="never"}
"#
    .replace("ADDRESS", &server.local_addr().to_string());
    let result = tokio::time::timeout(Duration::from_secs(8), run_client(&source)).await;
    server.stop().await?;
    result??;
    assert_eq!(requests.load(Ordering::SeqCst), 5);
    Ok(())
}
