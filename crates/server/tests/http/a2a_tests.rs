use super::{start, stop};
use anyhow::Result;
use http::{
    ClientOptions, NamedClient, Router, Server,
    http::{HeaderMap, Method},
    routing::post,
};
use serde_json::{Value, json};
use server::{Builder, config::ConfigFile};
use std::{path::Path, time::Duration};
use tokio::{net::TcpListener, sync::watch};

const SOURCE: &str = r#"
[access]
mode="strict"
[runtime]
instance_threads=1
[[channel]]
id="request"
capacity=0
publish=true
[[channel]]
id="reply"
capacity=0
publish=true
[[module]]
name="relay"
entrypoint="pool-relay.js"
[[module]]
name="counter"
entrypoint="pool-counter.js"
[[instance]]
id="counter"
module="counter"
[instance.hooks]
before_start=[{module="relay",handler="check"}]
[[instance.access.channel]]
id="request"
actions=["recv"]
[[instance.access.channel]]
id="reply"
actions=["send"]
[[http-server]]
module="relay"
id="public"
listen="127.0.0.1:8080"
[[http-server.endpoint]]
method="GET"
path="/count/{label}"
handler="count"
clients=[{principal="alice",token="alice-test"}]

[[model]]
id="private-chat"
engine="openai-chat"
model="Qwen"
base_url="https://model.invalid/v1/"

[[role]]
id="work"
[[role.tool]]
id="request_input"
actions=["view","call"]
[[role.tool]]
id="artifact_read"
actions=["view","call"]
[[role.tool]]
id="artifact_create"
actions=["view","call"]
[[role.tool]]
id="artifact_publish"
actions=["view","call"]
[[role.agent]]
id="stock"
actions=["view","run","send","manage","emit"]

[[principal]]
id="alice"
roles=["work"]
[[principal.access.channel]]
id="request"
actions=["send"]
[[principal.access.channel]]
id="reply"
actions=["recv"]
[[principal]]
id="bob"
roles=["work"]
[[principal]]
id="reader"
[[principal.access.agent]]
id="stock"
actions=["view"]

[[agent]]
id="stock"
name="Inventory"
description="Checks stock"
instruction="private prompt"
model="private-chat"
tools=["request_input","artifact_read","artifact_create","artifact_publish"]
roles=["work"]
[[agent.access.model]]
id="private-chat"
actions=["run"]

[[agent.expose]]
http_server="public"
path="/rpc"
artifact_input_modes=["application/json"]
artifact_output_modes=["application/json"]
artifact_inline_size='10B'
accept_client_contexts=true
[[agent.expose.clients]]
principal="alice"
token="alice-test"
[[agent.expose.clients]]
principal="bob"
token="bob-test"
[[agent.expose.clients]]
principal="reader"
token="reader-test"
[[agent.expose.skills]]
id="stock"
name="Check"
description="Check warehouse"
tags=["inventory"]
"#;

fn config(source: &str) -> Result<server::config::Project> {
    toml::from_str::<ConfigFile>(source)?
        .resolve(Path::new("tests/fixtures"))
        .map_err(anyhow::Error::from)
}

#[test]
fn rejects_broken_publications() -> Result<()> {
    config(SOURCE)?;
    for (from, to) in [
        ("http_server=\"public\"", "http_server='missing'"),
        ("application/json", "invalid"),
        (
            "artifact_output_modes=[\"application/json\"]",
            "artifact_output_modes=[]",
        ),
        ("application/json", "image/*"),
        (
            "artifact_output_modes=[\"application/json\"]",
            "artifact_output_modes=['text/*']",
        ),
        ("path=\"/rpc\"", "path='/{id}'"),
        ("path=\"/rpc\"", "path='/.well-known/agent-card.json'"),
        ("127.0.0.1:8080", "0.0.0.0:8080"),
        ("alice-test", "bob-test"),
        ("alice-test", ""),
        ("principal=\"alice\"", "principal='unknown'"),
        (
            "path=\"/rpc\"",
            "path='/rpc'\npublic_url='https://example.invalid/another'",
        ),
        ("path=\"/rpc\"", "path='/openapi.json'\n"),
    ] {
        let mut source = SOURCE.replace(from, to);
        if to.contains("openapi") {
            source = source.replace(
                "[[model]]",
                "[[http-server.openapi]]\nenabled=true\n[[model]]",
            )
        }
        assert!(config(&source).is_err(), "{to}");
    }
    Ok(())
}

async fn rpc(
    client: &NamedClient,
    url: &str,
    token: &str,
    method: &str,
    params: Value,
) -> Result<(u16, Value)> {
    let mut headers = HeaderMap::new();
    headers.insert("a2a-version", "1.0".parse()?);
    if !token.is_empty() {
        headers.insert("authorization", format!("Bearer {token}").parse()?);
    }
    let body = json!({"jsonrpc":"2.0","id":13,"method":method,"params":params}).to_string();
    let response = client
        .request(
            Method::POST,
            url,
            &[],
            headers,
            Some((body.into(), "application/json")),
        )
        .await?;
    let status = response.status().as_u16();
    let data = if status == 200 {
        let v: Value = serde_json::from_slice(response.body())?;
        assert_eq!(v["id"], 13);
        assert!(!v.to_string().contains("private"));
        v
    } else {
        Value::Null
    };
    Ok((status, data))
}

async fn exchange(base: &str) -> Result<()> {
    let client = ClientOptions::default().build()?;
    let endpoint = format!("{base}/rpc");
    let card_url = format!("{base}/.well-known/agent-card.json");
    let card = client
        .request(Method::GET, &card_url, &[], HeaderMap::new(), None)
        .await?;
    let card: Value = serde_json::from_slice(card.body())?;
    assert_eq!(card["supportedInterfaces"][0]["url"], endpoint);
    assert_eq!(card["name"], "Inventory");
    assert_eq!(
        card["defaultInputModes"],
        json!(["text/plain", "application/json"])
    );
    assert_eq!(
        card["defaultOutputModes"],
        json!(["text/plain", "application/json"])
    );
    assert_eq!(card["capabilities"]["streaming"], true);
    assert_eq!(card["skills"][0]["tags"][0], "inventory");
    for secret in ["private", "alice-test", "request_input", "bob-test"] {
        assert!(!card.to_string().contains(secret))
    }
    let request =
        json!({"message":{"messageId":"m1","role":"ROLE_USER","parts":[{"text":"stock"}]}});
    let send = |token, params| rpc(&client, &endpoint, token, "SendMessage", params);
    assert_eq!(send("", request.clone()).await?.0, 401);
    assert_eq!(send("wrong", request.clone()).await?.0, 401);
    assert_eq!(send("reader-test", request.clone()).await?.0, 403);
    assert_eq!(
        rpc(
            &client,
            &endpoint,
            "reader-test",
            "SendStreamingMessage",
            request.clone()
        )
        .await?
        .0,
        403
    );
    let mut upload = request.clone();
    upload["message"]["parts"]
        .as_array_mut()
        .unwrap()
        .push(json!({"filename":"x.json","mediaType":"application/json","raw":"e30="}));
    assert_eq!(send("reader-test", upload.clone()).await?.0, 403);
    upload["message"]["parts"][1]["mediaType"] = "image/png".into();
    assert_eq!(send("alice-test", upload).await?.1["error"]["code"], -32005);
    let task = send("alice-test", request.clone()).await?.1["result"]["task"].clone();
    assert_eq!(
        task["status"]["state"], "TASK_STATE_INPUT_REQUIRED",
        "{task}"
    );
    assert_eq!(task["status"]["message"]["parts"][0]["text"], "Where?");
    assert_eq!(
        send("alice-test", request.clone()).await?.1["result"]["task"],
        task
    );
    let mut conflicting = request.clone();
    conflicting["message"]["parts"][0]["text"] = json!("another request");
    assert_eq!(
        send("alice-test", conflicting).await?.1["error"]["code"],
        -32602
    );
    let mut foreign_context = request.clone();
    foreign_context["message"]["contextId"] = task["contextId"].clone();
    assert_eq!(
        send("bob-test", foreign_context).await?.1["error"]["code"],
        -32001
    );
    let key = json!({"id":task["id"]});
    for method in ["GetTask", "CancelTask", "SubscribeToTask"] {
        assert_eq!(
            rpc(&client, &endpoint, "bob-test", method, key.clone())
                .await?
                .1["error"]["code"],
            -32001
        );
    }
    let mut headers = HeaderMap::new();
    headers.insert("a2a-version", "1.0".parse()?);
    headers.insert("authorization", "Bearer alice-test".parse()?);
    let subscribe = json!({"jsonrpc":"2.0","id":"sub","method":"SubscribeToTask","params":key});
    let response = client
        .request(
            Method::POST,
            &endpoint,
            &[],
            headers,
            Some((subscribe.to_string().into(), "application/json")),
        )
        .await?;
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let mut decoder = http::SseDecoder::default();
    let frames = response
        .body()
        .iter()
        .filter_map(|b| decoder.push(*b))
        .collect::<Vec<_>>();
    assert_eq!(frames.len(), 1);
    let initial: Value = serde_json::from_slice(&frames[0])?;
    assert_eq!(
        initial,
        json!({"jsonrpc":"2.0","id":"sub","result":{"task":task}})
    );
    let mut reply = json!({"message":{"messageId":"m2","taskId":task["id"],"contextId":"wrong","role":"ROLE_USER","parts":[{"text":"west"}]}});
    assert_eq!(
        send("alice-test", reply.clone()).await?.1["error"]["code"],
        -32602
    );
    reply["message"]["contextId"] = task["contextId"].clone();
    assert_eq!(
        send("bob-test", reply.clone()).await?.1["error"]["code"],
        -32001
    );
    let result = send("alice-test", reply.clone()).await?.1;
    assert_eq!(send("alice-test", reply).await?.1, result);
    let done = &result["result"]["task"];
    assert_eq!(
        done["artifacts"][0]["parts"][0]["text"], "stock: west",
        "{result}"
    );
    assert_eq!(
        rpc(&client, &endpoint, "alice-test", "GetTask", key.clone())
            .await?
            .1["result"],
        *done
    );
    assert_eq!(
        rpc(
            &client,
            &endpoint,
            "alice-test",
            "SubscribeToTask",
            key.clone()
        )
        .await?
        .1["error"]["code"],
        -32004
    );
    assert_eq!(
        rpc(&client, &endpoint, "alice-test", "CancelTask", key)
            .await?
            .1["error"]["code"],
        -32002
    );
    let mut other = request;
    other["configuration"] = json!({"returnImmediately":true});
    let submitted = send("bob-test", other).await?.1;
    let submitted = &submitted["result"]["task"];
    assert_eq!(submitted["status"]["state"], "TASK_STATE_SUBMITTED");
    assert_ne!(submitted["id"], task["id"]);
    let canceled = rpc(
        &client,
        &endpoint,
        "bob-test",
        "CancelTask",
        json!({"id":submitted["id"]}),
    )
    .await?
    .1;
    assert_eq!(canceled["result"]["status"]["state"], "TASK_STATE_CANCELED");

    let mut report = json!({"message":{"messageId":"report","role":"ROLE_USER","parts":[{"text":"export"}]},
        "configuration":{"acceptedOutputModes":["text/plain","application/*"]}});
    let stream = json!({"jsonrpc":"2.0","id":22,"method":"SendStreamingMessage","params":report});
    let mut headers = HeaderMap::new();
    headers.insert("a2a-version", "1.0".parse()?);
    headers.insert("authorization", "Bearer alice-test".parse()?);
    let response = client
        .request(
            Method::POST,
            &endpoint,
            &[],
            headers,
            Some((stream.to_string().into(), "application/json")),
        )
        .await?;
    let mut decoder = http::SseDecoder::default();
    let frames = response
        .body()
        .iter()
        .filter_map(|b| decoder.push(*b))
        .map(|data| serde_json::from_slice::<Value>(&data))
        .collect::<Result<Vec<_>, _>>()?;
    let streamed: Vec<_> = frames
        .iter()
        .filter_map(|e| e["result"].get("artifactUpdate"))
        .map(|e| {
            assert_eq!(e["lastChunk"], true);
            assert_eq!(e["append"], false);
            e["artifact"].clone()
        })
        .collect();
    assert_eq!(
        frames.last().unwrap()["result"]["statusUpdate"]["status"]["state"],
        "TASK_STATE_COMPLETED",
        "{frames:?}"
    );
    let query = json!({"id":frames[0]["result"]["task"]["id"]});
    let saved = rpc(&client, &endpoint, "alice-test", "GetTask", query.clone())
        .await?
        .1;
    let items = &saved["result"]["artifacts"];
    assert_eq!(items, &json!(streamed));
    assert_eq!(items.as_array().unwrap().len(), 3, "{saved}");
    assert_eq!(items[0]["name"], "answer.txt");
    assert_eq!(items[1]["name"], "items.json");
    assert_eq!(
        items[1]["parts"],
        json!([{"filename":"items.json","mediaType":"application/json","data":{"qty":17}}])
    );
    assert_eq!(items[1].as_object().unwrap().len(), 3);
    let linked = &items[2]["parts"][0];
    assert_eq!(linked["filename"], "report.json");
    assert_eq!(linked["mediaType"], "application/json");
    let link = linked["url"].as_str().unwrap();
    assert!(link.starts_with(&format!("{endpoint}?task=")));
    assert!(!link.contains("alice-test"));
    assert!(linked.get("raw").is_none() && linked.get("data").is_none());
    let download = async |url: &str, token: &str| {
        let mut headers = HeaderMap::new();
        if !token.is_empty() {
            headers.insert("authorization", format!("Bearer {token}").parse().unwrap());
        }
        client.request(Method::GET, url, &[], headers, None).await
    };
    assert_eq!(download(link, "").await?.status(), 401);
    assert_eq!(download(link, "bob-test").await?.status(), 404);
    let tampered = format!(
        "{}00000000-0000-0000-0000-000000000000",
        &link[..link.len() - 36]
    );
    assert_eq!(download(&tampered, "alice-test").await?.status(), 404);
    let response = download(link, "alice-test").await?;
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.headers()["content-type"], "application/json");
    assert_eq!(
        serde_json::from_slice::<Value>(response.body())?,
        json!({"row":"x".repeat(4096)})
    );
    assert_eq!(
        send("alice-test", report.clone()).await?.1["result"]["task"],
        saved["result"]
    );
    assert_eq!(
        rpc(&client, &endpoint, "bob-test", "GetTask", query)
            .await?
            .1["error"]["code"],
        -32001
    );
    report["configuration"]["acceptedOutputModes"] = json!(["text/plain"]);
    assert_eq!(
        send("alice-test", report.clone()).await?.1["result"]["task"]["artifacts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    report["configuration"]["acceptedOutputModes"] = json!(["application/json"]);
    assert_eq!(send("alice-test", report).await?.1["error"]["code"], -32005);

    let named = json!({"jsonrpc":"2.0","id":"alias","method":"SendMessage","params":{
        "message":{"contextId":"ctx-oc-spore","messageId":"new-room","role":"ROLE_USER","parts":[{"text":"stock"}]},
        "configuration":{"returnImmediately":true}
    }});
    for (query, version, ok) in [
        ("", None, false),
        ("?A2A-Version=0.3", Some("1.0"), false),
        ("?A2A-Version=1.0", Some("0.3"), false),
        ("?A2A-Version=1.0", None, true),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer alice-test".parse()?);
        if let Some(version) = version {
            headers.insert("a2a-version", version.parse()?);
        }
        let response = client
            .request(
                Method::POST,
                &format!("{endpoint}{query}"),
                &[],
                headers,
                Some((named.to_string().into(), "application/json")),
            )
            .await?;
        let body: Value = serde_json::from_slice(response.body())?;
        if ok {
            assert_eq!(body["result"]["task"]["contextId"], "ctx-oc-spore");
        } else {
            assert_eq!(body["error"]["code"], -32009);
        }
    }

    let source = format!(
        r#"
[[http-client]]
id="transport"
headers={{Authorization="Bearer alice-test"}}
[[agent]]
id="warehouse"
[agent.a2a]
card_url="{card_url}"
http_client="transport"
[[channel]]
id="done"
capacity=1
publish=true
[[module]]
name="client"
entrypoint="a2a-client.js"
[[instance]]
id="client"
module="client"
[[instance.scheduler]]
min=1
max=1
restart={{policy="never"}}
"#
    );
    let client =
        Builder::new(toml::from_str::<ConfigFile>(&source)?.resolve(Path::new("tests/fixtures"))?);
    let done = client.runtime.channel("done").unwrap();
    let (tx, mut stop) = watch::channel(false);
    let run = client.run(stop.clone());
    let signal = async {
        assert!(done.wait_readable(&mut stop).await);
        tx.send_replace(true);
    };
    let (result, ()) = tokio::join!(run, signal);
    result.map_err(anyhow::Error::from)
}

#[tokio::test]
async fn authenticated_tasks_between_two_runtimes() -> Result<()> {
    let model = post(|body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let messages = request["messages"].as_array().unwrap();
        let choice = if messages[1]["content"] == "export" {
            if messages.len() == 2 {
                let call = |id: &str, name: &str, args: Value| json!({"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}});
                json!({"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[
                    call("first","artifact_create",json!({"artifact":"items.json","data":{"qty":17}})),
                    call("later","artifact_create",json!({"artifact":"items.json","data":{"private":42}})),
                    call("publish","artifact_publish",json!({"artifact":"items.json","version":0})),
                    call("repeat","artifact_publish",json!({"artifact":"items.json","version":0})),
                    call("report","artifact_create",json!({"artifact":"report.json","data":{"row":"x".repeat(4096)}})),
                    call("link","artifact_publish",json!({"artifact":"report.json","version":0}))
                ]}})
            } else {
                let result: Value =
                    serde_json::from_str(messages.last().unwrap()["content"].as_str().unwrap())
                        .unwrap();
                assert_eq!(result["published"], true, "{messages:?}");
                json!({"finish_reason":"stop","message":{"role":"assistant","content":"ready"}})
            }
        } else if messages[1]["content"] == "read file" {
            if messages.len() == 2 {
                json!({"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[
                    {"id":"read","type":"function","function":{"name":"artifact_read","arguments":r#"{"artifact":"items.json","version":0,"input":true}"#}}]}})
            } else {
                let read: Value =
                    serde_json::from_str(messages.last().unwrap()["content"].as_str().unwrap())
                        .unwrap();
                assert_eq!(read["text"], r#"{"qty":17}"#);
                json!({"finish_reason":"stop","message":{"role":"assistant","content":"read 17"}})
            }
        } else if messages.len() == 2 {
            json!({"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[
                {"id":"ask","type":"function","function":{"name":"request_input","arguments":r#"{"question":"Where?"}"#}}]}})
        } else {
            let answer = format!(
                "stock: {}",
                messages.last().unwrap()["content"].as_str().unwrap()
            );
            json!({"finish_reason":"stop","message":{"role":"assistant","content":answer}})
        };
        json!({"choices":[choice]}).to_string()
    });
    let model = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", model),
        Default::default(),
    )
    .await?;
    let addr = TcpListener::bind("127.0.0.1:0").await?.local_addr()?;
    let cfg = config(
        &SOURCE.replace("127.0.0.1:8080", &addr.to_string()).replace(
            "https://model.invalid",
            &format!("http://{}", model.local_addr()),
        ),
    )?;
    let servers = cfg.settings.http_servers.clone();
    let (tx, signal) = watch::channel(false);
    let builder = Builder::new(cfg);
    let request = builder.runtime.channel("request").unwrap();
    let mut monitor = signal.clone();
    let prepared = builder.prepare(signal.clone()).await?;
    let servers = start(&servers, prepared.dispatcher(), prepared.volumes()).await?;
    let client = ClientOptions::default().build()?;
    let count = async |label: &str, expected: &str| -> Result<()> {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer alice-test".parse()?);
        let response = client
            .request(
                Method::GET,
                &format!("http://{addr}/count/{label}"),
                &[],
                headers,
                None,
            )
            .await?;
        assert_eq!(response.status(), 200);
        assert_eq!(response.body(), expected.as_bytes());
        Ok(())
    };
    let work = async {
        count("before", "before:1").await?;
        assert!(request.wait_writable(&mut monitor).await);
        exchange(&format!("http://{addr}")).await?;
        count("after", "after:2").await
    };
    let work = async {
        let result = work.await;
        tx.send_replace(true);
        result
    };
    let (run, result) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(prepared.run(signal), work)
    })
    .await?;
    stop(servers).await?;
    model.stop().await?;
    run?;
    result
}
