use anyhow::Result;
use http::{
    Router, Server,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde_json::{Value, json};
use server::{
    Builder,
    config::{ConfigFile, ModelConfig, Project},
};
use std::path::Path;
use tokio::sync::{mpsc, watch};

fn resolve(source: &str) -> Result<Project> {
    toml::from_str::<ConfigFile>(source)?
        .resolve(Path::new("."))
        .map_err(anyhow::Error::from)
}

const BASE: &str = r#"
[[model]]
id = "chat"
engine = "openai-chat"
model = "Qwen"
"#;

#[test]
fn mixed_models_resolve_offline_and_redact_authorization() -> Result<()> {
    let config = resolve(&format!(
        r#"
        [[model]]
        id = "local"
        engine = "onnxruntime"
        path = "not-opened.onnx"
        {BASE}
        http_client = "cloud"
        stream = true
        api_key = "private-example"
        max_context_tokens = 4096
        [model.capabilities]
        vision = true
        tools = false
        [[http-client]]
        id = "cloud"
        base_url = "https://example.invalid/proxy/v1/"
    "#
    ))?;
    assert_eq!(config.resources.models.len(), 2);
    assert!(!format!("{:?}", config.resources.models).contains("private-example"));
    let ModelConfig::OpenAiChat(chat) = &config.resources.models["chat"] else {
        panic!()
    };
    assert_eq!(
        chat.endpoint.as_str(),
        "https://example.invalid/proxy/v1/chat/completions"
    );
    assert_eq!(chat.token_counting, inference::llm::TokenCounting::Auto);
    assert_eq!(chat.max_context_tokens.unwrap().get(), 4096);
    assert!(chat.stream);
    assert!(chat.capabilities.0[&inference::llm::Feature::Vision]);
    Ok(())
}

#[test]
fn rejects_mixed_settings_conflicts_and_invalid_urls() {
    let url = "base_url='https://example.invalid/v1/'\n";
    for extra in [
        "",
        "http_client='missing'",
        "base_url='file:///v1/'",
        "base_url='http://host/v1'",
        "base_url='http://host/v1/?key=x'",
        "base_url='http://user:pass@host/v1/'",
        "api_key=''",
        "api_key='secret value'",
        "device_id=0",
        "provider='cuda'",
        "path='file'",
        "max_context_tokens=0",
        "limits={max_concurrent_requests=0}",
        "limits={max_queue_size=-1}",
        "retry={max_attempts=0}",
        "retry={backoff='100ms',max_backoff='50ms'}",
        "token_counting='bad'",
        "enable_thinking='false'",
        "capabilities={tools=false,parallel_tool_calls=true}",
        "capabilities={typo=true}",
        "api_key=123",
        "http_client='c'\n[[http-client]]\nid='c'\nbase_url='https://host/'",
        "api_key='secret'\nhttp_client='c'\n[[http-client]]\nid='c'\nheaders={aUtHoRiZaTiOn='x'}",
        "[[model]]\nid='chat'\nengine='onnxruntime'\npath='file'",
        "[[model]]\nid='other'\nengine='onnxruntime'\npath='file'\nstream=true",
    ] {
        let base = if extra.is_empty() || extra.starts_with("base_url") {
            ""
        } else {
            url
        };
        let err = resolve(&format!("{BASE}{base}{extra}")).err().expect(extra);
        assert!(!format!("{err:#}").contains("secret"), "{err:#}");
    }
}

#[tokio::test]
async fn js_chat_uses_selected_client_and_preserves_history_and_usage() -> Result<()> {
    let (tx, mut requests) = mpsc::unbounded_channel();
    let route =
        post(move |headers: HeaderMap, body: String| async move {
            let request: Value = serde_json::from_str(&body).unwrap();
            let name = request["model"].as_str().unwrap().to_owned();
            tx.send((headers, request)).unwrap();
            if name == "slow" {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
            if name == "denied" {
                return (
                    StatusCode::UNAUTHORIZED,
                    "private-provider-error".to_string(),
                );
            }
            let text = if name == "Qwen" {
                r#"{"count":3}"#
            } else {
                "ok"
            };
            (StatusCode::OK,json!({
            "choices":[{"message":{"role":"assistant","content":text},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":4,"completion_tokens":2,"total_tokens":6}
        }).to_string())
        });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/prefix/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let dir = tempfile::tempdir()?;
    let base = format!("http://{}/prefix/v1/", server.local_addr());
    let config = toml::from_str::<ConfigFile>(&format!(
        r#"
        [[http-client]]
        id = "short"
        timeout = '250ms'
        base_url = "{base}"
        [[http-client]]
        id = "custom"
        headers = {{X-Test="custom"}}
        {BASE}
        http_client="custom"
        base_url="{base}"
        api_key="private-example"
        [[model]]
        id="system"
        engine="openai-chat"
        base_url="{base}"
        model="DeepSeek"
        [model.capabilities]
        structured_output=false
        tools=false
        [[model]]
        id="denied"
        engine="openai-chat"
        http_client="custom"
        base_url="{base}"
        model="denied"
        [[model]]
        id="slow"
        engine="openai-chat"
        http_client="short"
        model="slow"
        [[module]]
        name="main"
        entrypoint="main.js"
        [module.js]
        capabilities=["model"]
        [[instance]]
        id="main"
        module="main"
        [[instance.scheduler]]
        min=1
        max=1
        restart={{policy="never"}}
    "#
    ))?
    .resolve(dir.path())?;
    std::fs::write(
        dir.path().join("main.js"),
        r#"
        const chat = Model.get("chat"), system = Model.get("system");
        const messages = [{role:"user",content:"Сколько?"}];
        const options = {maxTokens:32,responseFormat:{type:"json_object"}};
        const first = await chat.chat(messages, options);
        if(first.finishReason !== "stop" || first.json.count !== 3 ||
           first.usage.inputTokens !== 4 || first.usage.outputTokens !== 2 ||
           first.usage.totalTokens !== 6) throw Error("wrong result");
        messages.push(first.message,{role:"user",content:"next"});
        const next = await system.chat(messages);
        if(next.message.content !== "ok" || next.json !== undefined) throw Error("text");
        for (const promise of [chat.run(), chat.chat([]), chat.chat([{role:"other",content:"x"}])]) {
            try {await promise; throw Error("allowed");} catch(e) {if(!(e instanceof TypeError)) throw e;}
        }
        for(const [invoke,code] of [
            [() => system.chat(messages,options),"MODEL_UNSUPPORTED"],
            [() => system.chat(messages,{tools:[{name:"x",inputSchema:{type:"object"}}]}),"MODEL_UNSUPPORTED"],
            [() => chat.chat([{role:"user",content:[{type:"image",mimeType:"image/invalid",data:new Uint8Array([1])}]}]),"MODEL_UNSUPPORTED"],
            [() => Model.get("denied").chat(messages),"MODEL_AUTH_FAILED"],
            [() => Model.get("slow").chat(messages),"MODEL_TIMEOUT"]
        ]) {
            try {await invoke(); throw Error("allowed");}
            catch(e) {if(!(e instanceof ModelError) || e.code!==code || !e.details.modelId || e.message.includes("private")) throw e;}
        }
    "#,
    )?;
    let (_tx, stop) = watch::channel(false);
    Builder::new(config).run(stop).await?;
    server.stop().await?;
    let (headers, first) = requests.try_recv()?;
    assert_eq!(headers["authorization"], "Bearer private-example");
    assert_eq!(headers["x-test"], "custom");
    assert_eq!(
        first,
        json!({"model":"Qwen","max_tokens":32,"stream":false,"messages":[{"role":"user","content":"Сколько?"}],"response_format":{"type":"json_object"}})
    );
    let (headers, second) = requests.try_recv()?;
    assert!(!headers.contains_key("authorization") && !headers.contains_key("x-test"));
    assert_eq!(
        second["messages"][1],
        json!({"role":"assistant","content":r#"{"count":3}"#})
    );
    let (headers, third) = requests.try_recv()?;
    assert_eq!(third["model"], "denied");
    assert!(!headers.contains_key("authorization"));
    assert_eq!(requests.try_recv()?.1["model"], "slow");
    assert!(requests.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn model_view_does_not_authorize_chat() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = toml::from_str::<ConfigFile>(&format!(
        r#"
        [access]
        mode="strict"
        {BASE}
        base_url="http://127.0.0.1:1/v1/"
        [[module]]
        name="main"
        entrypoint="main.js"
        [[instance]]
        id="reader"
        module="main"
        [[instance.access.model]]
        id="chat"
        actions=["view"]
    "#
    ))?
    .resolve(dir.path())?;
    std::fs::write(
        dir.path().join("main.js"),
        r#"
        const model = Model.get("chat");
        try {
            await model.chat([{role:"user",content:"hello"}]);
            throw Error("expected denial");
        } catch(e) {
            if (!(e instanceof AccessDeniedError)) throw e;
        }
    "#,
    )?;
    let (_tx, stop) = watch::channel(false);
    Builder::new(config).run(stop).await.map_err(Into::into)
}

#[tokio::test]
async fn multimodal_chat_snapshots_ordered_parts_and_rejects_unsupported_inputs() -> Result<()> {
    let (tx, mut requests) = mpsc::unbounded_channel();
    let route = post(move |body: String| async move {
        tx.send(serde_json::from_str::<Value>(&body).unwrap())
            .unwrap();
        r#"{"choices":[{"message":{"role":"assistant","content":"{}"},"finish_reason":"stop"}]}"#
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join("input"))?;
    std::fs::write(dir.path().join("input/photo.jpg"), [9, 1, 2, 3, 8])?;
    let config = toml::from_str::<ConfigFile>(&format!(
        r#"
        [[volume]]
        id="files"
        path="input"
        read_only=true
        {BASE}
        base_url="http://{address}/v1/"
        [model.capabilities]
        vision=true
        video=true
        [[model]]
        id="text"
        engine="openai-chat"
        base_url="http://{address}/v1/"
        model="text"
        [model.capabilities]
        vision=false
        video=false
        audio=false
        [[module]]
        name="main"
        entrypoint="main.js"
        [module.js]
        capabilities=["model","bytes","image","volume"]
        [[instance]]
        id="main"
        module="main"
        [[instance.scheduler]]
        min=1
        max=1
        restart={{policy="never"}}
    "#,
        address = server.local_addr()
    ))?
    .resolve(dir.path())?;
    std::fs::write(
        dir.path().join("main.js"),
        r#"
        const model = Model.get("chat");
        const bytes = await Volume.get("files").get("photo.jpg").read();
        const frame = Image.fromTensor(Tensor.fromTypedArray(new Uint8Array([5,6,7]),[1,1,1,3]),{layout:"NHWC"});
        const parts = [
            {type:"text",text:"first"},
            {type:"image",mimeType:"image/jpeg",data:bytes.subarray(1,4)},
            {type:"text",text:"second"},
            {type:"image",data:frame},
            {type:"audio",mimeType:"audio/wav",data:Bytes.copyFrom(bytes.subarray(2,4))},
            {type:"video",mimeType:"video/mp4",data:bytes.subarray(3,4)}
        ];
        const send = (target,content) => target.chat([{role:"user",content}],{responseFormat:{type:"json_object"}});
        const pending = send(model,parts);
        bytes.fill(0);
        parts[0].text = "changed";
        if (!(pending instanceof Promise) || !(await pending).json) throw Error("missing json");
        for (const part of [parts[1],parts[3],parts[4],parts[5]]) {
            try { await send(Model.get("text"), [part]); throw Error("allowed"); }
            catch(e) { if(!(e instanceof ModelError) || e.code!=="MODEL_UNSUPPORTED") throw e; }
        }
        let accessed = false;
        for (const content of [
            [], [,parts[0]], [{type:"text",get text(){accessed=true;return "x";}}],
            [{type:"image",data:bytes}], [{type:"audio",data:frame}],
            [{type:"image",data:new Uint8Array(),mimeType:"image/jpeg"}],
            [{type:"image",data:"https://example.invalid",mimeType:"image/jpeg"}],
            [{type:"image_url",image_url:{url:"file:///etc/hosts"}}]
        ]) {
            const promise = send(model,content);
            try { await promise; throw Error("accepted bad part"); }
            catch(e) { if(!(e instanceof TypeError)) throw e; }
        }
        if(accessed) throw Error("getter ran");
    "#,
    )?;
    let (_tx, stop) = watch::channel(false);
    Builder::new(config).run(stop).await?;
    server.stop().await?;
    let request = requests.try_recv()?;
    assert!(requests.try_recv().is_err());
    let parts = request["messages"][0]["content"].as_array().unwrap();
    assert_eq!(parts.len(), 6);
    assert_eq!(parts[0], json!({"type":"text","text":"first"}));
    assert_eq!(
        parts[1],
        json!({"type":"image_url","image_url":{"url":"data:image/jpeg;base64,AQID"}})
    );
    assert_eq!(parts[2]["text"], "second");
    assert!(
        parts[3]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/jpeg;base64,/9j/")
    );
    assert_eq!(
        parts[4],
        json!({"type":"input_audio","input_audio":{"data":"AgM=","format":"wav"}})
    );
    assert_eq!(
        parts[5],
        json!({"type":"video_url","video_url":{"url":"data:video/mp4;base64,Aw=="}})
    );
    Ok(())
}

#[tokio::test]
async fn tool_round_trip_applies_schema_only_to_the_final_answer() -> Result<()> {
    let (tx, mut requests) = mpsc::unbounded_channel();
    let route = post(move |body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let messages = &request["messages"];
        let (finish, message) = if messages[0]["content"] == "bad" {
            (
                "stop",
                json!({"role":"assistant","content":r#"{"count":"bad"}"#}),
            )
        } else if messages.as_array().unwrap().len() == 1 {
            (
                "tool_calls",
                json!({"role":"assistant","content":null,"tool_calls":[
                    {"type":"function","id":"c1","function":{"name":"check_stock","arguments":r#"{"sku":"A"}"#}}
                ]}),
            )
        } else {
            (
                "stop",
                json!({"role":"assistant","content":r#"{"count":3}"#}),
            )
        };
        tx.send(request).unwrap();
        json!({"choices":[{"finish_reason":finish,"message":message}]}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let dir = tempfile::tempdir()?;
    let config = toml::from_str::<ConfigFile>(&format!(
        r#"
        {BASE}
        base_url="http://{}/v1/"
        [model.capabilities]
        tools=true
        parallel_tool_calls=false
        structured_output=true
        [[module]]
        name="main"
        entrypoint="main.js"
        [module.js]
        capabilities=["model"]
        [[instance]]
        id="main"
        module="main"
        [[instance.scheduler]]
        min=1
        max=1
        restart={{policy="never"}}
    "#,
        server.local_addr()
    ))?
    .resolve(dir.path())?;
    std::fs::write(
        dir.path().join("main.js"),
        r#"
        const model = Model.get("chat");
        const options = {
            tools:[{name:"check_stock",description:"Stock",inputSchema:{
                type:"object",properties:{sku:{type:"string"}},required:["sku"],additionalProperties:false
            }}],
            responseFormat:{type:"json_schema",name:"stock",schema:{
                type:"object",properties:{count:{type:"integer"}},required:["count"],additionalProperties:false
            }}
        };
        const messages = [{role:"user",content:"stock?"}];
        const first = await model.chat(messages,options);
        const [call] = first.message.toolCalls;
        if(first.finishReason!=="tool_calls" || first.message.content!==null || first.json!==undefined ||
           call.id!=="c1" || call.name!=="check_stock" || call.arguments.sku!=="A") throw Error("tool call");
        messages.push(first.message);
        const answer = {role:"tool",toolCallId:call.id,content:"3"};
        for (const [history,params] of [
            [messages,options],
            [[messages[0]],{maxTokens:0}],
            [[messages[0]],{maxTokens:1.5}],
            [[...messages,{...answer,toolCallId:"other"}],options],
            [[...messages,answer,answer],options],
            [[messages[0]],{tools:[{name:"bad name",inputSchema:{}}]}],
            [[messages[0]],{responseFormat:{type:"json_schema",name:"bad",schema:{$ref:"https://example.invalid/schema"}}}],
        ]) {
            try { await model.chat(history,params); throw Error("accepted invalid request"); }
            catch(e) { if(!(e instanceof TypeError)) throw e; }
        }
        messages.push(answer);
        const result = await model.chat(messages,options);
        if(result.json.count !== 3 || JSON.parse(result.message.content).count!==3) throw Error("wrong result");
        try { await model.chat([{role:"user",content:"bad"}],options); throw Error("bad schema"); }
        catch(e) { if(!(e instanceof ModelError) || e.code!=="MODEL_SCHEMA_VIOLATION") throw e; }
    "#,
    )?;
    let (_tx, stop) = watch::channel(false);
    Builder::new(config).run(stop).await?;
    server.stop().await?;
    let first = requests.try_recv()?;
    assert_eq!(first["parallel_tool_calls"], false);
    assert_eq!(first["tools"][0]["type"], "function");
    assert_eq!(
        first["tools"][0]["function"]["parameters"]["required"],
        json!(["sku"])
    );
    assert_eq!(first["response_format"]["json_schema"]["strict"], true);
    assert_eq!(first["response_format"]["json_schema"]["name"], "stock");
    let follow = requests.try_recv()?;
    assert_eq!(follow["response_format"], first["response_format"]);
    assert_eq!(
        follow["messages"][1]["tool_calls"][0]["function"]["arguments"],
        r#"{"sku":"A"}"#
    );
    assert_eq!(
        follow["messages"][2],
        json!({"role":"tool","tool_call_id":"c1","content":"3"})
    );
    assert_eq!(requests.try_recv()?["messages"][0]["content"], "bad");
    assert!(requests.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn stock_example_round_trips_a_registered_tool() -> Result<()> {
    let (tx, mut requests) = mpsc::unbounded_channel();
    let route = post(move |body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let reply = if request["messages"].as_array().unwrap().len() == 1 {
            json!({"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[
                {"type":"function","id":"provider-42","function":{"name":"check_stock","arguments":r#"{"sku":"A-17"}"#}}
            ]}})
        } else {
            json!({"finish_reason":"stop","message":{"role":"assistant","content":r#"{"sku":"A-17","count":37}"#}})
        };
        tx.send(request).unwrap();
        json!({"choices":[reply]}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/llm");
    let source = std::fs::read_to_string(dir.join("config.toml"))?
        .replace("127.0.0.1:8001", &server.local_addr().to_string());
    let config = toml::from_str::<ConfigFile>(&source)?.resolve(&dir)?;
    let (_tx, stop) = watch::channel(false);
    Builder::new(config).run(stop).await?;
    server.stop().await?;
    let first = requests.try_recv()?;
    assert_eq!(first["tools"][0]["function"]["name"], "check_stock");
    let schema: Value =
        serde_json::from_slice(&std::fs::read(dir.join("schemas/check_stock.json"))?)?;
    assert_eq!(first["tools"][0]["function"]["parameters"], schema);
    let follow = requests.try_recv()?;
    assert_eq!(follow["messages"][2]["tool_call_id"], "provider-42");
    assert_eq!(
        serde_json::from_str::<Value>(follow["messages"][2]["content"].as_str().unwrap())?,
        json!({"sku":"A-17","count":37})
    );
    assert_eq!(follow["response_format"]["type"], "json_object");
    assert!(requests.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn stock_agent_example_round_trips_streamed_tool_calls() -> Result<()> {
    use channel::Operation;
    let (tx, mut requests) = mpsc::unbounded_channel();
    let route = post(move |headers: HeaderMap, body: String| async move {
        assert_eq!(headers["authorization"], "Bearer local-test-key");
        let request: Value = serde_json::from_str(&body).unwrap();
        let frames = if request["messages"].as_array().unwrap().len() == 2 {
            vec![
                json!({"index":0,"delta":{"tool_calls":[{"index":0,"id":"stock-42","type":"function",
                    "function":{"name":"check_stock","arguments":"{\"sku\":"}}]}}),
                json!({"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"A-17\"}"}}]},"finish_reason":"tool_calls"}),
            ]
        } else {
            vec![json!({"index":0,"delta":{"content":"37"},"finish_reason":"stop"})]
        };
        tx.send(request).unwrap();
        let mut body = String::new();
        for choice in frames {
            body.push_str(&format!("data: {}\n\n", json!({"choices":[choice]})));
        }
        body + "data: [DONE]\n\n"
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/llm");
    let source = std::fs::read_to_string(dir.join("agent.toml"))?
        .replace("[[model]]", "[[model]]\napi_key='local-test-key'")
        .replace("127.0.0.1:8001", &server.local_addr().to_string());
    let builder = Builder::new(toml::from_str::<ConfigFile>(&source)?.resolve(&dir)?);
    let output = builder.runtime.channel("result").unwrap();
    let (tx, stop) = watch::channel(false);
    let run = builder.run(stop);
    tokio::pin!(run);
    let packet = tokio::select! {
        result=&mut run => {result?;anyhow::bail!("agent stopped before producing a result")},
        message=async {
            match output.recv(runtime::instance::InstanceId::next()) {
                Operation::Ready(message)=>message,
                Operation::Pending(wait)=>wait.await.unwrap(),
                Operation::Closed=>panic!("missing result"),
            }
        }=>message,
        _=tokio::time::sleep(std::time::Duration::from_secs(5))=>anyhow::bail!("stock agent timed out"),
    };
    tx.send_replace(true);
    run.await?;
    server.stop().await?;
    for field in ["meta", "data"] {
        assert!(
            matches!(packet.get(&field.encode_utf16().collect::<Vec<_>>()),Some(runtime::Field::Bytes(data)) if !data.is_empty())
        );
    }
    let first = requests.try_recv()?;
    assert_eq!(first["stream"], true);
    assert_eq!(first["tools"][0]["function"]["name"], "check_stock");
    let follow = requests.try_recv()?;
    assert_eq!(follow["messages"][2]["tool_calls"][0]["id"], "stock-42");
    assert_eq!(follow["messages"][3]["tool_call_id"], "stock-42");
    assert_eq!(
        serde_json::from_str::<Value>(follow["messages"][3]["content"].as_str().unwrap())?,
        json!({"sku":"A-17","count":37})
    );
    assert!(requests.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn standalone_agent_finishes_without_configured_agents() -> Result<()> {
    let (tx, mut requests) = mpsc::unbounded_channel();
    let route = post(move |body: String| async move {
        tx.send(serde_json::from_str::<Value>(&body).unwrap())
            .unwrap();
        json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"120"}}]})
            .to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/agent");
    let source = std::fs::read_to_string(dir.join("config.toml"))?
        .replace("127.0.0.1:8001", &server.local_addr().to_string());
    let config = toml::from_str::<ConfigFile>(&source)?.resolve(&dir)?;
    assert!(config.settings.agents.is_empty());
    let (_tx, stop) = watch::channel(false);
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        Builder::new(config).run(stop),
    )
    .await??;
    server.stop().await?;
    let request = requests.try_recv()?;
    assert_eq!(request["messages"].as_array().unwrap().len(), 1);
    assert_eq!(request["messages"][0]["role"], "user");
    assert!(request.get("tools").is_none());
    assert!(requests.try_recv().is_err());
    Ok(())
}
