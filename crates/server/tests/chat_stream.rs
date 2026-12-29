use anyhow::Result;
use futures_util::{StreamExt, stream};
use http::{
    Router, Server,
    body::Body,
    routing::{get, post},
};
use serde_json::{Value, json};
use server::{Builder, config::ConfigFile};
use std::{io, sync::Arc, time::Duration};
use tokio::sync::{Notify, watch};

async fn run(code: &str) -> Result<()> {
    let gate = Arc::new(Notify::new());
    let ack = gate.clone();
    let route = post(move |body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let prompt = request["messages"][0]["content"].as_str().unwrap();
        if request["stream"] == false {
            assert!(request.get("stream_options").is_none());
            return Body::from(json!({"choices":[{"message":{"role":"assistant","content":prompt},"finish_reason":"stop"}]}).to_string());
        }
        assert_eq!(request["stream_options"]["include_usage"], true);
        let chunk = |text: &str, finish: Value| {
            format!(
                "data: {}\r\n\r\n",
                json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":finish}]})
            )
        };
        let first = chunk(prompt, Value::Null);
        let end = chunk("!", json!("stop"))
            + "data: {\"choices\":[],\"usage\":{\"total_tokens\":5}}\n\ndata: [DONE]\n\n";
        if prompt == "broken" {
            return Body::from(first);
        }
        let wait = prompt == "gate";
        let stalled = prompt == "stalled";
        Body::from_stream(
            stream::once(async move { Ok::<_, io::Error>(first) }).chain(stream::once(
                async move {
                    if wait {
                        gate.notified().await;
                    }
                    if stalled {
                        std::future::pending::<()>().await;
                    }
                    Ok(end)
                },
            )),
        )
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route).route(
            "/v1/ack",
            get(move || async move {
                ack.notify_one();
                "ok"
            }),
        ),
        Default::default(),
    )
    .await?;
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("main.js"), code)?;
    let config = toml::from_str::<ConfigFile>(&format!(
        r#"
        [[http-client]]
        id="local"
        base_url="http://{}/v1/"
        [[model]]
        id="chat"
        model="test"
        engine="openai-chat"
        http_client="local"
        stream=true
        [[channel]]
        id="events"
        capacity=0
        publish=true
        [[channel]]
        id="lossy"
        capacity=1
        policy="drop"
        publish=true
        [[module]]
        name="main"
        entrypoint="main.js"
        [module.js]
        capabilities=["model","codec","channel","http_client"]
        [[instance]]
        id="worker"
        module="main"
        [[instance.scheduler]]
        min=1
        max=1
        restart={{policy="never"}}
    "#,
        server.local_addr()
    ))?
    .resolve(dir.path())?;
    let (_tx, stop) = watch::channel(false);
    tokio::time::timeout(Duration::from_secs(4), Builder::new(config).run(stop)).await??;
    server.stop().await?;
    Ok(())
}

#[tokio::test]
async fn callback_runs_before_eof_and_streams_are_isolated() -> Result<()> {
    run(r#"
        const model = Model.get("chat");
        const input = content => [{role:"user",content}];
        const fragments=[];
        const [first,second] = await Promise.all([
            model.chat(input("gate"),{async onText(text){
                if(text==="gate") await HttpClient.get("local").request("ack");
                fragments.push(text);
            }}),
            model.chat(input("тест"))
        ]);
        if(fragments.join()!=="gate,!" || first.message.content!=="gate!" ||
           second.message.content!=="тест!" || first.usage.totalTokens!==5) throw Error("stream");
        const whole = Model.get("chat",{stream:false});
        const collected=[];
        await whole.chat(input("whole"),{onText:text=>collected.push(text)});
        if(collected.join()!=="whole" || (await model.chat(input("still"))).message.content!=="still!") throw Error("override");
        try {
            await model.chat(input("stalled"),{async onText(){throw Error("abort callback");}});
            throw Error("missed rejection");
        } catch(e) {if(e.message!=="abort callback") throw e;}
    "#).await
}

#[tokio::test]
async fn explicit_channel_orders_events_and_interrupts_waiting_http() -> Result<()> {
    run(r#"
        const model=Model.get("chat"), channel=Channel.get("events");
        const send=(content,params)=>model.chat([{role:"user",content}],params);
        const recv=async()=>Codec.unmarshal((await channel.recv()).getField("event"));
        for(const options of [{channel,onText(){}},{channel:Channel.get("lossy")},{requestId:""},{onText:5}]) {
            try {await send("x",options);throw Error("invalid options accepted");}
            catch(e){if(!(e instanceof TypeError))throw e;}
        }
        const task=send("hi",{channel,requestId:"mine"});
        const a=await recv(),b=await recv(),done=await recv();
        const result=await task;
        if(a.type!=="delta" || a.text!=="hi" || b.text!=="!" || done.type!=="done" ||
           done.finishReason!==result.finishReason || done.message.content!=="hi!" ||
           ![a,b,done].every(e=>e.requestId==="mine")) throw Error("events");
        const broken=send("broken",{channel});
        const part=await recv(),error=await recv();
        if(!part.requestId || error.requestId!==part.requestId || error.type!=="error" ||
           error.code!=="MODEL_STREAM_INTERRUPTED") throw Error("missing stream error");
        try {await broken;throw Error("accepted partial");} catch(e){if(e.code!==error.code)throw e;}
        const stalled=send("stalled",{channel});
        await recv();
        channel.close();
        try {await stalled;throw Error("accepted closed");} catch(e){if(e.code!=="CHANNEL_CLOSED")throw e;}
    "#).await
}
