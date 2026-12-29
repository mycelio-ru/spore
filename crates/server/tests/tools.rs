use anyhow::Result;
use server::{Builder, config::ConfigFile};
use tokio::sync::watch;

const CONFIG: &str = concat!(
    r#"
[access]
mode="strict"
[[module]]
name="inventory"
entrypoint="inventory.js"
[[module]]
name="main"
entrypoint="main.js"
[module.js]
capabilities=["tool"]
[[tool]]
id="check_stock"
module="inventory"
handler="checkStock"
description="Available units"
input_schema='"#,
    env!("CARGO_MANIFEST_DIR"),
    r#"/tests/fixtures/schemas/sku-required.json'
max_concurrent=1
[[tool]]
id="blocked"
module="inventory"
handler="checkStock"
input_schema='"#,
    env!("CARGO_MANIFEST_DIR"),
    r#"/tests/fixtures/schemas/object.json'
[[tool]]
id="hidden"
module="inventory"
handler="checkStock"
input_schema='"#,
    env!("CARGO_MANIFEST_DIR"),
    r#"/tests/fixtures/schemas/object.json'
[[instance]]
id="main"
module="main"
tools=["check_stock","blocked"]
[[instance.access.tool]]
id="check_stock"
actions=["view","call"]
[[instance.access.tool]]
id="blocked"
actions=["view"]
[[instance.access.tool]]
id="hidden"
actions=["call"]
"#
);

async fn run(config: &str, main: &str) -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("main.js"), main)?;
    std::fs::write(
        dir.path().join("inventory.js"),
        r#"
        let called=false;
        export async function cached(call) {
            const sku=call.arguments.sku;
            if(sku==="null")return call.respond(null);
            if(sku==="missing")return call.respond();
            if(sku==="invalidJson")return call.respond({value:undefined});
            if(sku==="fake")return {respond:true,result:10};
            const item={sku,counts:[10]};
            const decision=call.respond(item);
            item.counts[0]=0;
            await Promise.resolve();
            return decision;
        }
        export function confirm(call) {
            const sku=call.arguments.sku;
            if(sku==="same")return call.respond({counts:[10],sku});
            if(sku==="conflict")return call.respond(11);
            if(sku==="null")return call.respond(null);
        }
        export async function policy(call) {
            if (called || call.name!=="beforeTool" || call.phase!=="before" ||
                call.tool.id!=="check_stock" || !call.callId || call.subject!==Access.current().executor.id ||
                call.agent || call.task || !Object.isFrozen(call) || !Object.isFrozen(call.arguments))
                throw Error("snapshot");
            called=true;
            await Promise.resolve();
            switch (call.arguments.sku) {
                case "approval": return call.requestApproval("private reason");
                case "deny": return call.deny("private reason");
                case "throw": throw Error("private diagnostic");
                case "invalid": return true;
                case "timeout": await new Promise(()=>{}); break;
                case "allow": return call.allow();
            }
        }
        export async function checkStock({sku}) {
            if(called || typeof Volume !== "undefined" || typeof Tool !== "undefined") throw Error("isolation");
            called=true;
            if(sku==="context") return arguments[1];
            if(sku==="error") throw Error("private diagnostic");
            if(sku==="wait") await new Promise(()=>{});
            return {sku, count:5, caller:Access.current().executor.id};
        }
    "#,
    )?;
    let config = toml::from_str::<ConfigFile>(config)?.resolve(dir.path())?;
    let (_tx, stop) = watch::channel(false);
    Builder::new(config).run(stop).await.map_err(Into::into)
}

#[tokio::test]
async fn isolated_calls_validate_arguments_and_preserve_initiator() -> Result<()> {
    run(CONFIG,r#"
        const stock=Tool.get("check_stock");
        const schema=stock.definition();
        if(schema.name!=="check_stock" || schema.description!=="Available units") throw Error("definition");
        schema.inputSchema.required=[];
        if(stock.definition().inputSchema.required[0]!=="sku") throw Error("mutable schema");
        const args={sku:"A"};
        const pending=stock.call(args);
        args.sku="changed";
        const [a,b]=await Promise.all([pending,stock.call({sku:"B"})]);
        if(a.sku!=="A" || b.sku!=="B" || a.count!==5 || a.caller!==Access.current().executor.id) throw Error("result");
        const ids=new Set();
        for(const [args,code] of [[{},"TOOL_INVALID_ARGUMENTS"],[{sku:3},"TOOL_INVALID_ARGUMENTS"],[{sku:"error"},"TOOL_EXECUTION_FAILED"]]){
            try{await stock.call(args);throw Error("accepted");}catch(e){
                if(!(e instanceof ToolError) || e.code!==code || e.details.toolId!=="check_stock" ||
                    !e.details.callId || ids.has(e.details.callId) || e.message.includes("private")) throw e;
                ids.add(e.details.callId);
            }
        }
        try{Tool.get("hidden");throw Error("visible");}catch(e){if(!(e instanceof ReferenceError))throw e;}
        try{await Tool.get("blocked").call({sku:"A"});throw Error("allowed");}catch(e){if(e.code!=="TOOL_ACCESS_DENIED")throw e;}
    "#).await
}

#[tokio::test]
async fn shared_export_isolates_instance_hook_and_tool() -> Result<()> {
    let source = CONFIG
        .replace("capabilities=[\"tool\"]", "capabilities=['tool','channel']")
        .replacen("module=\"inventory\"", "module='main'", 1)
        .replace(
            "max_concurrent=1",
            "capabilities=[]\nhooks={before_tool=[{module='main',handler='checkStock',capabilities=['channel']}]}",
        );
    run(
        &source,
        r#"
        let count=0;
        export function checkStock(input) {
            if (++count!==1 || typeof Tool!=="undefined") throw Error("shared state");
            if (input.phase==="before") {
                if (typeof Channel==="undefined") throw Error("hook capability");
                if (input.arguments.sku==="blocked") return input.deny("blocked");
                return input.allow();
            }
            if (typeof Channel!=="undefined") throw Error("tool capability");
            return input.sku;
        }
        if (typeof Tool!=="undefined") {
            count=42;
            const tool=Tool.get("check_stock");
            try {await tool.call({sku:"blocked"});throw Error("missing check");}
            catch(e) {if(e.code!=="TOOL_ACCESS_DENIED") throw e;}
            for(const sku of ["A","B"]) {
                if(await tool.call({sku})!==sku || count!==42) throw Error("instance state");
            }
        }
    "#,
    )
    .await
}

#[tokio::test]
async fn ready_responses_validate_json_and_keep_later_checks() -> Result<()> {
    let source = CONFIG.replace(
        "max_concurrent=1",
        r#"[tool.hooks]
before_tool=[
    {module="inventory",handler="cached"},
    {module="inventory",handler="confirm"},
    {module="inventory",handler="policy"}
]"#,
    );
    run(
        &source,
        r#"
        const stock=Tool.get("check_stock");
        for(const sku of ["allow","same"]) {
            const result=await stock.call({sku});
            if(result.sku!==sku || result.counts[0]!==10)throw Error("wrong snapshot");
        }
        if(await stock.call({sku:"null"})!==null)throw Error("lost null");
        for(const sku of ["conflict","approval","deny","throw","invalidJson","missing","fake"]) {
            try {await stock.call({sku}); throw Error("accepted "+sku);}
            catch(e) {if(e.code!=="TOOL_ACCESS_DENIED")throw e;}
        }
        try {await stock.call({sku:1}); throw Error("skipped schema");}
        catch(e) {if(e.code!=="TOOL_INVALID_ARGUMENTS")throw e;}
    "#,
    )
    .await
}

#[tokio::test]
async fn before_tool_blocks_invalid_decisions_and_releases_capacity() -> Result<()> {
    let source = CONFIG.replace(
        "max_concurrent=1",
        r#"max_concurrent=1
[tool.hooks]
before_tool=[{module="inventory",handler="policy",limits={execution_timeout="200ms"}}]"#,
    );
    run(&source,r#"
        const stock=Tool.get("check_stock");
        for (const sku of ["deny","approval","throw","invalid","timeout"]) {
            try {await stock.call({sku}); throw Error("accepted "+sku);}
            catch(e) {
                if(e.code!=="TOOL_ACCESS_DENIED" || e.message.includes("private") || !e.details.callId) throw e;
            }
        }
        try {await stock.call({});throw Error("accepted invalid arguments");}
        catch(e) {if(e.code!=="TOOL_INVALID_ARGUMENTS") throw e;}
        for(const sku of ["allow","implicit"]) {
            if((await stock.call({sku})).sku!==sku) throw Error("blocked "+sku);
        }
    "#).await?;
    assert!(
        run(
            &source.replace("handler=\"policy\"", "handler=\"missing\""),
            ""
        )
        .await
        .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn revoke_while_before_tool_is_waiting_prevents_dispatch() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("main.js"),
        r#"
        try {
            await Tool.get("check_stock").call({sku:"A"});
            throw Error("dispatched after revocation");
        } catch(e) {
            if (e.code !== "TOOL_ACCESS_DENIED") throw e;
        }
    "#,
    )?;
    std::fs::write(
        dir.path().join("inventory.js"),
        r#"
        export async function gate(call) {
            await Channel.get("ready").send(Message.builder().build());
            await Channel.get("proceed").recv();
            return call.allow();
        }
        export function checkStock() { return 1; }
    "#,
    )?;
    let source = CONFIG.replace(
        "max_concurrent=1",
        "hooks={before_tool=[{module='inventory',handler='gate',capabilities=['channel']}]}",
    ) + r#"
[[instance.access.channel]]
id="ready"
actions=["send"]
[[instance.access.channel]]
id="proceed"
actions=["recv"]
[[channel]]
id="ready"
publish=true
capacity=1
[[channel]]
id="proceed"
publish=true
capacity=1
"#;
    let builder = Builder::new(toml::from_str::<ConfigFile>(&source)?.resolve(dir.path())?);
    let ready = builder.runtime.channel("ready").unwrap();
    let proceed = builder.runtime.channel("proceed").unwrap();
    let (_tx, mut stop) = watch::channel(false);
    let prepared = builder.prepare(stop.clone()).await?;
    let access = prepared.access_manager();
    let run = prepared.run(stop.clone());
    let revoke = async {
        assert!(ready.wait_readable(&mut stop).await);
        assert!(access.revoke("group:main", "tool:check_stock", "call")?);
        proceed.try_send(runtime::Message::default()).unwrap();
        Ok::<_, anyhow::Error>(())
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::try_join!(async { run.await.map_err(anyhow::Error::from) }, revoke)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn timeout_releases_slot() -> Result<()> {
    run(&CONFIG.replace("max_concurrent=1","max_concurrent=1\ntimeout='200ms'"),r#"
        const stock=Tool.get("check_stock");
        try{await stock.call({sku:"wait"});throw Error("accepted");}catch(e){if(e.code!=="TOOL_TIMEOUT")throw e;}
        if((await stock.call({sku:"B"})).count!==5) throw Error("slot");
    "#).await
}

#[test]
fn rejects_invalid_bindings_before_launch() {
    for (from, to) in [
        ("max_concurrent=1", "max_concurrent=0"),
        (
            "max_concurrent=1",
            "hooks={before_tool=[{module='inventory',handler='policy',background=true}]}",
        ),
        ("max_concurrent=1", "timeout='0ms'"),
        ("module=\"inventory\"", "module=\"missing\""),
        ("handler=\"checkStock\"", "handler=\"\""),
        ("tools=[\"check_stock\",\"blocked\"]", "tools=[\"unknown\"]"),
        ("sku-required.json", "invalid.json"),
        ("capabilities=[\"tool\"]", "capabilities=[]"),
        ("id=\"hidden\"", "id=\"blocked\""),
    ] {
        let file = toml::from_str::<ConfigFile>(&CONFIG.replace(from, to)).unwrap();
        assert!(file.resolve(std::path::Path::new(".")).is_err(), "{to}");
    }
}

#[tokio::test]
async fn tool_context_is_opt_in_and_does_not_change_volume_access() -> Result<()> {
    for enabled in [false, true] {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir(dir.path().join("open"))?;
        std::fs::create_dir(dir.path().join("closed"))?;
        std::fs::write(dir.path().join("open/item"), "ok")?;
        std::fs::write(dir.path().join("closed/item"), "private")?;
        std::fs::write(
            dir.path().join("helper.js"),
            r#"
            export async function probe() {
                try { Volume.get("closed"); throw Error("visible"); }
                catch(e) { if(!(e instanceof ReferenceError)) throw e; }
                return await Volume.get("open").get("item").readText();
            }
            await probe();
        "#,
        )?;
        std::fs::write(
            dir.path().join("inventory.js"),
            r#"
            import {probe} from "./helper.js";
            export async function checkStock({sku},context) {
                try { Volume.get("closed"); throw Error("visible"); }
                catch(e) { if(!(e instanceof ReferenceError)) throw e; }
                if(await probe()!=="ok" || await Volume.get("open").get("item").readText()!=="ok") throw Error("volume");
                if(sku==="plain") return arguments.length===1 && context===undefined;
                const left=context.remainingMs();
                if(!Object.isFrozen(context) || arguments.length!==2 || !context.callId ||
                   left<=0 || left>30000 || "emit" in context || "taskId" in context ||
                   "readArtifact" in context || "contextId" in context || "agentId" in context) throw Error("context");
                return context.callId;
            }
        "#,
        )?;
        let main = if enabled {
            r#"
            const tool=Tool.get("check_stock");
            if("context" in tool.definition() || "callId" in tool.definition().inputSchema.properties) throw Error("schema");
            const one=await tool.call({sku:"A"},{callId:"fake",taskId:"fake"});
            const two=await tool.call({sku:"B"});
            if(one==="fake" || one===two || !one.startsWith("call-")) throw Error("callId");
        "#
        } else {
            r#"if(!await Tool.get("check_stock").call({sku:"plain"})) throw Error("extra argument");"#
        };
        std::fs::write(dir.path().join("main.js"), main)?;
        let fields = if enabled {
            r#"context=["call_id","remaining_ms","agent_id","task_id","context_id","emit","read_artifact"]"#
        } else {
            ""
        };
        let source = CONFIG.replace(
            "max_concurrent=1",
            &format!("max_concurrent=1\ncapabilities=['volume']\n{fields}"),
        ) + r#"
[[instance.access.volume]]
id="open"
actions=["read"]
[[volume]]
id="open"
path="open"
[[volume]]
id="closed"
path="closed"
"#;
        let config = toml::from_str::<ConfigFile>(&source)?.resolve(dir.path())?;
        let (_tx, stop) = watch::channel(false);
        Builder::new(config).run(stop).await?;
    }
    assert!(
        toml::from_str::<ConfigFile>(&CONFIG.replace("max_concurrent=1", "context=['task']"))
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn context_handle_is_not_a_json_result() -> Result<()> {
    run(
        &CONFIG.replace("max_concurrent=1", "context=['call_id']"),
        r#"
        try { await Tool.get("check_stock").call({sku:"context"}); throw Error("leak"); }
        catch(e) { if(e.code!=="TOOL_EXECUTION_FAILED") throw e; }
    "#,
    )
    .await
}

#[tokio::test]
async fn background_after_tool_can_wait_for_the_callers_next_action() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("inventory.js"),
        r#"
        export function checkStock({sku}, ctx) {return {sku,id:ctx.callId};}
        export async function audit(call) {
            if (call.result.id!==call.callId || !Object.isFrozen(call.result) ||
                call.result.sku!=="A" || call.outcome!=="success" || !call.started ||
                call.subject!==Access.current().executor.id || call.agent || call.task)
                throw Error("snapshot");
            await Channel.get("signal").recv();
            await Channel.get("signal").send(Message.builder().build());
        }
    "#,
    )?;
    std::fs::write(
        dir.path().join("main.js"),
        r#"
        const result=await Tool.get("check_stock").call({sku:"A"});
        if(result.sku!=="A") throw Error("result");
        const signal=Channel.get("signal");
        await signal.send(Message.builder().build());
        await signal.recv();
    "#,
    )?;
    let source = CONFIG
        .replace("capabilities=[\"tool\"]", "capabilities=['tool','channel']")
        .replace(
            "max_concurrent=1",
            r#"max_concurrent=1
context=["call_id"]
[tool.hooks]
after_tool=[{module="inventory",handler="audit",capabilities=["channel"],background=true}]"#,
        )
        + r#"
[[instance.access.channel]]
id="signal"
actions=["send","recv"]
[[channel]]
id="signal"
capacity=0
publish=true
"#;
    let config = toml::from_str::<ConfigFile>(&source)?.resolve(dir.path())?;
    let (_tx, stop) = watch::channel(false);
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        Builder::new(config).run(stop),
    )
    .await?
    .map_err(Into::into)
}

const LIVE: &str = concat!(
    r#"
[access]
mode="strict"
[[module]]
name="inventory"
entrypoint="inventory.js"
[module.js]
capabilities=["channel"]
[[module]]
name="client"
entrypoint="client.js"
[module.js]
capabilities=["channel","tool"]
[[tool]]
id="check"
instance="cache"
handler="check"
context=["call_id","remaining_ms"]
input_schema='"#,
    env!("CARGO_MANIFEST_DIR"),
    r#"/tests/fixtures/schemas/key-required.json'
[[tool]]
id="quick"
instance="cache"
handler="check"
timeout='100ms'
context=["call_id","remaining_ms"]
input_schema='"#,
    env!("CARGO_MANIFEST_DIR"),
    r#"/tests/fixtures/schemas/object.json'
[[instance]]
id="cache"
module="inventory"
[[instance.access.channel]]
id="ready"
actions=["send"]
[[instance.access.channel]]
id="signal"
actions=["recv"]
[[instance.access.channel]]
id="done"
actions=["recv"]
[[instance.scheduler]]
min=1
max=1
restart={policy="never"}
[[instance]]
id="client"
module="client"
tools=["check","quick"]
[[instance.access.channel]]
id="ready"
actions=["recv"]
[[instance.access.channel]]
id="signal"
actions=["send"]
[[instance.access.channel]]
id="done"
actions=["send"]
[[instance.access.tool]]
id="check"
actions=["view","call"]
[[instance.access.tool]]
id="quick"
actions=["view","call"]
[[instance.scheduler]]
min=1
max=1
restart={policy="never"}
[[channel]]
id="ready"
capacity=1
publish=true
[[channel]]
id="signal"
capacity=1
publish=true
[[channel]]
id="done"
capacity=0
publish=true
"#
);

#[test]
fn live_tool_requires_one_fixed_instance_target() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (from, to) in [
        ("instance=\"cache\"", "instance='unknown'"),
        ("instance=\"cache\"", ""),
        ("instance=\"cache\"", "module='inventory'\ninstance='cache'"),
        ("instance=\"cache\"", "capabilities=[]\ninstance='cache'"),
        ("min=1", "min=0"),
        ("max=1", "max=2"),
    ] {
        let config = toml::from_str::<ConfigFile>(&LIVE.replace(from, to))?;
        assert!(config.resolve(dir.path()).is_err(), "{from} -> {to}");
    }
    Ok(())
}

async fn live(config: &str, client: &str) -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("inventory.js"),
        r#"
        const ready=()=>Channel.get("ready").send(Message.builder().build());
        let count=0, saved;
        export async function check({key},ctx) {
            if(!ctx.callId || !Object.isFrozen(ctx) || ctx.remainingMs()<=0) throw Error("bad context");
            if(saved){
                try { saved.remainingMs(); throw Error("context still live"); }
                catch(e) { if(e.code!=="TOOL_CANCELLED") throw e; }
            }
            saved=ctx;
            const n=++count;
            if(key==="hold") {
                await ready();
                await Channel.get("signal").recv();
            }
            if(key==="fail") throw Error("private diagnostic");
            if(key==="invalid") return undefined;
            await Promise.resolve();
            return {n,count,instance:Access.current().executor.id,call:ctx.callId};
        }
        await ready();
        await Channel.get("done").recv();
    "#,
    )?;
    std::fs::write(
        dir.path().join("client.js"),
        format!(
            r#"
        const check=key=>Tool.get("check").call({{key}});
        const quick=key=>Tool.get("quick").call({{key}});
        const ready=()=>Channel.get("ready").recv();
        const signal=()=>Channel.get("signal").send(Message.builder().build());
        const done=()=>Channel.get("done").send(Message.builder().build());
        const code=p=>p.then(()=>"success",e=>e.code);
        await ready();
        {client}
    "#
        ),
    )?;
    for threads in [1, 2] {
        let project = format!("[runtime]\ninstance_threads={threads}\n{config}");
        let config = toml::from_str::<ConfigFile>(&project)?.resolve(dir.path())?;
        let (_tx, stop) = watch::channel(false);
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            Builder::new(config).run(stop),
        )
        .await??;
    }
    Ok(())
}

#[tokio::test]
async fn live_tool_serializes_calls_while_main_waits_on_a_channel() -> Result<()> {
    live(LIVE,r#"
        try {
            if(await code(check(1))!=="TOOL_INVALID_ARGUMENTS") throw Error("schema");
            const held=check("hold");
            await ready();
            if(await code(quick("queued"))!=="TOOL_TIMEOUT") throw Error("not serialized");
            await signal();
            const one=await held, two=await check("next");
            if(one.count!==1 || two.count!==2 || one.instance!==two.instance ||
               one.instance===Access.current().executor.id || one.call===two.call) throw Error("state");
            if(await code(check("fail"))!=="TOOL_EXECUTION_FAILED" ||
               await code(check("invalid"))!=="TOOL_EXECUTION_FAILED") throw Error("failure");
            const timed=code(quick("hold"));
            await ready();
            if(await timed!=="TOOL_TIMEOUT") throw Error("deadline");
            const after=check("after");
            await signal();
            if((await after).n!==6) throw Error("recovery");
        } finally {await done();}
    "#).await
}

#[tokio::test]
async fn live_tool_does_not_redirect_requests_after_restart() -> Result<()> {
    live(&LIVE.replacen("policy=\"never\"","policy='always',max_retries=1,delay='0ms'",1),r#"
        const first=await check("first");
        const active=code(check("hold"));
        await ready();
        const queued=code(check("queued"));
        await done();
        await ready();
        let closing;
        try {
            if(await active!=="UNKNOWN_TOOL_RESULT" || await queued!=="TOOL_UNAVAILABLE") throw Error("old requests");
            const next=await check("next");
            if(next.n!==1 || next.instance===first.instance) throw Error("restart");
            // done() confirms delivery, so wait for an in-flight call to observe shutdown.
            closing=code(check("hold"));
            await ready();
        } finally {await done();}
        if(await closing!=="UNKNOWN_TOOL_RESULT") throw Error("pending call survived shutdown");
        if(await code(check("closed"))!=="TOOL_UNAVAILABLE") throw Error("not closed");
    "#).await
}
