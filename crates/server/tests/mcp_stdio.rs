use anyhow::Result;
use server::{Builder, config::ConfigFile};
use std::{path::Path, time::Duration};
use tokio::sync::watch;

const SOURCE: &str = r#"
[access]
mode="strict"
[[tool]]
id="increment"
mcp={command="python3",args=["server.py","literal $HOME ; space"],tool="next"}
[[tool]]
id="read"
timeout='500ms'
[tool.mcp]
command="python3"
args=["server.py","literal $HOME ; space"]
tool="current"
[[tool]]
id="blocked"
mcp={command="python3",args=["server.py","literal $HOME ; space"],tool="next"}
[[module]]
name="app"
entrypoint="main.js"
[[instance]]
id="app"
module="app"
tools=["increment","read","blocked"]
[[instance.access.tool]]
id="increment"
actions=["view","call"]
[[instance.access.tool]]
id="read"
actions=["view","call"]
[[instance.access.tool]]
id="blocked"
actions=["view"]
[[instance.scheduler]]
min=1
max=1
restart={policy="never"}
"#;

fn config(source: &str, dir: &Path) -> Result<server::config::Project> {
    toml::from_str::<ConfigFile>(source)?
        .resolve(dir)
        .map_err(anyhow::Error::from)
}

#[test]
fn rejects_ambiguous_transports() -> Result<()> {
    let dir = tempfile::tempdir()?;
    config(SOURCE, dir.path())?;
    for (from, to) in [
        ("command=\"python3\"", "command=''"),
        ("command=\"python3\",", ""),
        ("command=\"python3\",", "url='https://example.invalid/',"),
        (
            "command=\"python3\",",
            "command='python3',url='https://example.invalid/',",
        ),
        ("id=\"read\"", "id='read'\nhttp_client='client'"),
        ("id=\"read\"", "id='read'\ncontext=['task_id']"),
        ("tool=\"next\"", "tool=''"),
    ] {
        assert!(
            config(&SOURCE.replace(from, to), dir.path()).is_err(),
            "{to}"
        );
    }
    Ok(())
}

async fn run(js: &str) -> Result<String> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("server.py"),
        include_str!("fixtures/mcp_stdio.py"),
    )?;
    std::fs::write(
        dir.path().join("main.js"),
        format!(
            r#"
        const inc=Tool.get("increment"), read=Tool.get("read");
        async function expect(promise,code){{
            try {{await promise;}} catch(e) {{ if(e.code===code)return; throw e; }}
            throw Error("expected "+code);
        }}
        {js}
    "#
        ),
    )?;
    let builder = Builder::new(config(SOURCE, dir.path())?);
    let (_tx, stop) = watch::channel(false);
    tokio::time::timeout(Duration::from_secs(8), builder.run(stop)).await??;
    let trace = dir.path().join("trace");
    Ok(if trace.exists() {
        std::fs::read_to_string(trace)?
    } else {
        String::new()
    })
}

#[tokio::test]
async fn lookup_and_denial_do_not_launch_a_child() -> Result<()> {
    let trace =
        run(r#"await expect(Tool.get("blocked").call({key:"secret"}),"TOOL_ACCESS_DENIED");"#)
            .await?;
    assert!(trace.is_empty());
    Ok(())
}

#[tokio::test]
async fn shares_process_but_checks_each_tool_and_stops_at_eof() -> Result<()> {
    let trace = run(r#"
        const definitions=await Promise.all([inc.definition(),read.definition()]);
        if(definitions[0].name!=="increment" || definitions[1].name!=="read")throw Error("alias");
        await expect(read.call({key:123}),"TOOL_INVALID_ARGUMENTS");
        const first=await inc.call({key:"A"});
        await expect(Tool.get("blocked").call({key:"secret"}),"TOOL_ACCESS_DENIED");
        const second=await read.call({key:"B"});
        if(first.count!==1 || second.count!==1 || second.key!=="B")throw Error("state");
        const replies=await Promise.all([inc.call({key:"C"}),inc.call({key:"D"})]);
        if(replies[0].key!=="C" || replies[1].key!=="D" || replies[0].count+replies[1].count!==5)
            throw Error("parallel results");
    "#)
    .await?;
    assert!(
        trace.starts_with("start\nlist\nlist\nnext A\ncurrent B\n"),
        "{trace}"
    );
    assert_eq!(trace.lines().count(), 8, "{trace}");
    assert!(trace.ends_with("stop\n"));
    Ok(())
}

#[tokio::test]
async fn cancellation_and_broken_responses_reset_without_replaying() -> Result<()> {
    let trace = run(r#"
        await read.definition();
        await expect(read.call({key:"wait"}),"TOOL_TIMEOUT");
        await expect(read.call({key:"crash"}),"UNKNOWN_TOOL_RESULT");
        await expect(read.call({key:"oversize"}),"UNKNOWN_TOOL_RESULT");
        const result=await read.call({key:"last"});
        if(result.key!=="last")throw Error("stale result");
    "#)
    .await?;
    assert!(
        trace.starts_with("start\nlist\ncurrent wait\ncancel\nstop\n"),
        "{trace}"
    );
    assert_eq!(trace.matches("start\n").count(), 4, "{trace}");
    assert_eq!(trace.matches("current crash").count(), 1);
    assert_eq!(trace.matches("current oversize").count(), 1);
    assert!(trace.ends_with("current last\nstop\n"));
    Ok(())
}

async fn worker_project() -> Result<(http::Server, String, tempfile::TempDir)> {
    use http::{Router, Server, routing::post};
    use serde_json::{Value, json};

    let chat = post(|body: String| async move {
        let body: Value = serde_json::from_str(&body).unwrap();
        let tools = body["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["function"]["name"], "increment");
        assert_eq!(
            tools[0]["function"]["parameters"]["required"],
            json!(["key"])
        );
        let messages = body["messages"].as_array().unwrap();
        let choice = if messages.len() == 2 {
            let key = if messages[1]["content"] == "crash" {
                "crash"
            } else {
                "from_agent"
            };
            json!({"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[
                {"id":"one","type":"function","function":{"name":"increment","arguments":json!({"key":key}).to_string()}}]}})
        } else {
            let last = messages.last().unwrap();
            assert_eq!(last["tool_call_id"], "one");
            let result: Value = serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
            assert_eq!(result, json!({"count":1,"key":"from_agent"}));
            json!({"finish_reason":"stop","message":{"role":"assistant","content":"ok"}})
        };
        json!({"choices":[choice]}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", chat),
        Default::default(),
    )
    .await?;
    let source = format!(
        r#"{SOURCE}
[[instance.access.agent]]
id="worker"
actions=["view","run"]
[[instance.access.channel]]
id="done"
actions=["send"]
[[channel]]
id="done"
capacity=1
publish=true
[[model]]
id="model"
engine="openai-chat"
model="mock"
base_url="http://{}/v1/"
[[agent]]
id="worker"
model="model"
instruction="Test"
tools=["increment","blocked"]
[[agent.access.tool]]
id="increment"
actions=["view","call"]
[[agent.access.tool]]
id="blocked"
actions=["view","call"]
[[agent.access.model]]
id="model"
actions=["run"]
"#,
        server.local_addr()
    );
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("server.py"),
        include_str!("fixtures/mcp_stdio.py"),
    )?;
    Ok((server, source, dir))
}

async fn run_worker(source: &str, dir: &Path, js: &str) -> Result<()> {
    std::fs::write(
        dir.join("main.js"),
        format!(
            r#"
        const agent=Agent.get("worker");
        {js}
        await Channel.get("done").send(Message.builder().build());
    "#
        ),
    )?;
    let builder = Builder::new(config(source, dir)?);
    let done = builder.runtime.channel("done").unwrap();
    let (tx, mut stop) = watch::channel(false);
    let mut run = Box::pin(builder.run(stop.clone()));
    tokio::time::timeout(Duration::from_secs(8), async {
        tokio::select! {
            result=&mut run=>{result?;anyhow::bail!("agent stopped before completion")},
            _=done.wait_readable(&mut stop)=>{}
        }
        tx.send_replace(true);
        run.await.map_err(anyhow::Error::from)
    })
    .await?
}

#[tokio::test]
async fn agent_sends_only_allowed_stdio_tools_to_model() -> Result<()> {
    let (server, source, dir) = worker_project().await?;
    run_worker(&source,dir.path(),r#"
        const task=agent.run(agent.tasks.create(Task.builder().setMessage("check").build()));
        await task.wait();
        if(task.status!=="completed" || task.result.message.content!=="ok")throw Error("failed run");
    "#).await?;
    server.stop().await?;
    assert_eq!(
        std::fs::read_to_string(dir.path().join("trace"))?,
        "start\nlist\nnext from_agent\nstop\n"
    );
    Ok(())
}

#[tokio::test]
async fn recovery_mcp_stdio_resumes_approval_and_never_repeats_a_lost_call() -> Result<()> {
    let (server, source, dir) = worker_project().await?;
    let source = source
        .replace(
            "actions=[\"view\",\"run\"]",
            "actions=['view','run','approve']",
        )
        .replace(
            "[[agent.access.tool]]\nid=\"increment\"",
            "[agent.recovery]\nvolume='journal'\n[[agent.access.tool]]\nid='increment'",
        )
        + "\n[[volume]]\nid='journal'\npath='journal'\n";
    std::fs::create_dir(dir.path().join("journal"))?;
    let run = async |code: &str| run_worker(&source, dir.path(), code).await;
    run(r#"
        const task=agent.run(agent.tasks.create(Task.builder().setMessage("check")
            .setDetached(true).setApproval("always").build()));
        await task.wait();
        if(task.status!=="approvalRequired")throw Error("expected approval");
    "#)
    .await?;
    run(r#"
        const [task]=agent.tasks.find();
        await task.approvals.find()[0].approve();
        await task.wait();
        if(task.status!=="completed" || task.result.message.content!=="ok")throw Error("resume failed");
        const lost=agent.run(agent.tasks.create(Task.builder().setMessage("crash").build()));
        await lost.wait();
        if(lost.error.code!=="UNKNOWN_TOOL_RESULT")throw Error("missing error");
    "#).await?;
    run(r#"
        const tasks=agent.tasks.find();
        if(tasks.length!==2 || !tasks.some(t=>t.status==="completed") ||
            !tasks.some(t=>t.status==="failed" && t.error.code==="UNKNOWN_TOOL_RESULT" &&
                t.events.find({filter:e=>e.type==="toolResultUnknown"}).length===1))throw Error("wrong history");
    "#).await?;
    server.stop().await?;
    assert_eq!(
        std::fs::read_to_string(dir.path().join("trace"))?,
        "start\nlist\nstop\nstart\nlist\nnext from_agent\nnext crash\n"
    );
    Ok(())
}
