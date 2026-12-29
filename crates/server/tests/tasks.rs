use anyhow::Result;
use server::{Builder, config::ConfigFile};
use tokio::sync::watch;

const CONFIG: &str = concat!(
    r#"
[access]
mode="strict"
[[model]]
id="chat"
engine="openai-chat"
model="Qwen"
base_url="https://example.invalid/v1/"

[[tool]]
id="stock"
module="app"
handler="unused"
input_schema='"#,
    env!("CARGO_MANIFEST_DIR"),
    r#"/tests/fixtures/schemas/object.json'
[[role]]
id="worker"
[[role.model]]
id="chat"
actions=["run"]
[[role.tool]]
id="stock"
actions=["view","call"]

[[agent]]
id="a"
model="chat"
instruction="Help"
tools=["stock"]
roles=["worker"]
[agent.context]
concurrency="parallel"
[[agent]]
id="b"
model="chat"
instruction="Help"
roles=["worker"]

[[module]]
name="app"
entrypoint="main.js"
[module.js]
capabilities=["agent","volume"]

[[instance]]
id="app"
module="app"
roles=["worker"]
[[instance.access.agent]]
id="a"
actions=["view","run"]
[[instance.access.agent]]
id="b"
actions=["view"]
[[instance.access.volume]]
id="signal"
actions=["write"]
[[instance.scheduler]]
min=1
max=1
restart={policy="never"}
[[volume]]
id="signal"
path="."
"#
);

async fn run(code: &str) -> Result<()> {
    run_with(CONFIG, code).await
}

async fn run_with(source: &str, code: &str) -> Result<()> {
    run_project(source, code, None).await
}

async fn run_project(source: &str, code: &str, inventory: Option<&str>) -> Result<()> {
    let dir = tempfile::tempdir()?;
    if let Some(js) = inventory {
        std::fs::write(dir.path().join("inventory.js"), js)?;
    }
    std::fs::write(
        dir.path().join("main.js"),
        format!(
            r#"
        const a=Agent.get("a"), b=Agent.get("b");
        function check(ok, label) {{if(!ok) throw Error(label);}}
        function expect(type, fn) {{
            try{{ fn(); }}catch(e){{if(e instanceof type)return; throw e;}}
            throw Error("expected "+type.name);
        }}
        {code}
        await Volume.get("signal").get("done").write(new Uint8Array([1]));
    "#
        ),
    )?;
    let config = toml::from_str::<ConfigFile>(source)?.resolve(dir.path())?;
    let (tx, stop) = watch::channel(false);
    let done = dir.path().join("done");
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        // A single test may launch several projects. Keep each runtime off the test thread stack.
        let mut run = Box::pin(Builder::new(config).run(stop));
        tokio::select! {
            result=&mut run => {result?; anyhow::bail!("agent stopped before shutdown")},
            ()=async {while !done.exists() {tokio::task::yield_now().await;}}=>{}
        }
        tx.send_replace(true);
        run.await.map_err(anyhow::Error::from)
    })
    .await?
}

#[tokio::test]
async fn registration_indexes_and_reusable_snapshots() -> Result<()> {
    registration_scenario(CONFIG).await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn recovery_database_registration_indexes_and_reusable_snapshots() -> Result<()> {
    let (admin, connection, name) = recovery_database_fixture().await?;
    let result = registration_scenario(&format!(
        "{CONFIG}
[runtime.database]
{connection}"
    ))
    .await;
    admin
        .query(format!("REMOVE DATABASE {name}"))
        .await?
        .check()?;
    result
}

async fn registration_scenario(source: &str) -> Result<()> {
    run_with(source, r#"
        const metadata={order:{id:42}};
        const builder=Task.builder().setMessage("Hello").setMetadata(metadata).setDetached(true).setPriority(-4);
        metadata.order.id=10;
        const request=builder.build();
        builder.setPriority(3).setMetadata({});
        check(Object.isFrozen(request)&&request.id===undefined&&a.tasks.find().length===0,"build");
        const ctx=a.contexts.create(Context.builder().build());
        check(ctx instanceof Context && ctx.concurrency==="parallel","agent default");
        const t=ctx.tasks.create(request);
        check(t instanceof Task && t.status==="created" && t.ownerId==="a" && t.contextId===ctx.id,"identity");
        check(t.parent===undefined && t.executorId===undefined && t.startedAt===undefined && t.createdAt>0,"not started");
        check(t.priority===-4 && t.detached && t.metadata.order.id===42,"snapshot");
        t.metadata.order.id=1;
        check(Agent.get("a").tasks.get(t.id).metadata.order.id===42,"copy");
        const next=a.tasks.create(request);
        check(next.id!==t.id && next.contextId!==ctx.id && next.priority===-4,"reuse");
        const child=t.subtasks.create(request);
        const grand=child.subtasks.create(request);
        check(child.parentId===t.id && child.contextId!==t.contextId && grand.parent.parent.id===t.id,"tree");
        check(t.subtasks.find().length===1 && t.subtasks.get(child.id).id===child.id,"direct");
        check(a.tasks.find().map(t=>t.id).join() === [t,next,child,grand].map(t=>t.id).join(),"order");
        check(a.contexts.get(ctx.id).tasks.find({filter:x=>x.id===t.id}).length===1,"context");
        for(const f of [()=>t.subtasks.get(grand.id),()=>ctx.tasks.get(child.id),()=>b.tasks.get(t.id),
            ()=>b.contexts.get(ctx.id),()=>a.tasks.get(ctx.id)]) expect(ReferenceError,f);
        expect(AccessDeniedError,()=>b.tasks.create(request));
        const other=a.contexts.create(Context.builder().setConcurrency("reject").build());
        check(other.concurrency==="reject","override");
        const snapshot=other.tasks.create(builder.build());
        const found=other.tasks.find({filter:x=>{other.tasks.create(request);return true;}});
        check(found.length===1 && found[0].id===snapshot.id && other.tasks.find().length===2,"reentry");
    "#).await
}

#[tokio::test]
async fn validation_and_tool_restrictions_are_atomic() -> Result<()> {
    run(r#"
        const builder=Task.builder().setMessage([{type:"text",text:"hello"}]);
        const allowed=builder.setTools(["stock"]).build();
        const restricted=builder.setTools([]).build();
        const parent=a.tasks.create(restricted);
        const child=parent.subtasks.create(Task.builder().setMessage("child").build());
        check(child.priority===0 && child.detached===false,"defaults");
        expect(AccessDeniedError,()=>child.subtasks.create(allowed));
        expect(AccessDeniedError,()=>a.tasks.create(builder.setTools(["unknown"]).build()));
        for(const f of [()=>Task.builder().build(),()=>builder.setMessage([]),()=>builder.setMessage(42),
            ()=>builder.setTools(["stock","stock"]),()=>builder.setDetached(0),()=>builder.setPriority(1.2),
            ()=>builder.setMetadata(builder),()=>builder.setMetadata({get x(){throw Error("getter");}}),
            ()=>Context.builder().setConcurrency("invalid"),()=>a.tasks.create({message:"x"}),
            ()=>a.contexts.create(allowed),()=>a.tasks.create(Context.builder().build()),
            ()=>a.tasks.find({filter:()=>1}),()=>new Task(),()=>new Context()]) expect(TypeError,f);
        check(a.tasks.find().length===2 && a.contexts.find().length===2,"no partial writes");
    "#).await
}

fn publishing() -> String {
    CONFIG.replace(
        r#"actions=["view","run"]"#,
        r#"actions=["view","run","emit","manage"]"#,
    )
}

#[tokio::test]
async fn subscriptions_replay_tail_and_close_independently() -> Result<()> {
    run_with(&publishing(),r#"
        const request=Task.builder().setMessage("Hello").build();
        const task=a.tasks.create(request);
        const saved=a.tasks.get(task.id);
        const [start,input]=task.events.find();
        check(start instanceof Event && start.type==="status" && start.data.status===task.status &&
            start.timestamp===task.createdAt && start.agentId==="a" && start.taskId===task.id &&
            start.contextId===task.contextId,"status");
        const msg=saved.messages.get(input.data.message.id);
        check(msg.role==="user" && msg.content==="Hello" && saved.messages.find().length===1,"message");
        check(Object.isFrozen(input.data.message)&&Object.isFrozen(input.data)&&Object.isFrozen(input),"readonly");
        const other=a.tasks.create(request);
        for(const f of [()=>other.events.get(start.id),()=>other.messages.get(msg.id),
            ()=>other.events.subscribe({after:start.id}),()=>task.events.subscribe({after:"missing"})]) expect(ReferenceError,f);
        for(const name of ["message","status","delta","final","usage","error","toolCall",""]) {
            expect(TypeError,()=>task.emit(name,{}));
        }
        const tail=saved.events.subscribe();
        const replay=task.events.subscribe({after:start.id});
        const data={percent:25};
        task.emit("progress",data);
        data.percent=99;
        const first=await tail.next();
        check(first.value.data.percent===25 && first.value.type==="progress","snapshot");
        const [x,y]=await Promise.all([replay.next(),replay.next()]);
        check(x.value.id===input.id && y.value.id===first.value.id,"after");
        const pending=tail.next();
        await tail.return();
        check((await pending).done && (await tail.next()).done && task.status==="created","return");
        const live=replay.next();
        task.emit("progress",{percent:50});
        check((await live).value.data.percent===50,"live");
        const child=task.subtasks.create(request);
        await saved.cancel();
        await task.cancel();
        check(child.status==="canceled" && task.status==="canceled" && saved.finishedAt===task.finishedAt &&
             task.finishedAt>=task.createdAt && other.status==="created","cancel");
        check((await replay.next()).value.data.status==="canceled" && (await replay.next()).done,"end");
        const all=[];
        for await(const e of task.events) all.push(e.id);
        check(all.length===5 && new Set(all).size===5 && (await saved.events.subscribe().next()).done,"closed history");
        check(task.events.find({filter:e=>e.type==="progress"}).length===2 && task.messages.find().length===1,"projection");
        expect(TypeError,()=>task.emit("progress",{}));
        expect(AccessDeniedError,()=>task.subtasks.create(request));
    "#).await
}

#[tokio::test]
async fn event_permissions_and_early_break() -> Result<()> {
    run(r#"
        const task=a.tasks.create(Task.builder().setMessage("Hello").build());
        expect(AccessDeniedError,()=>task.emit("progress",{}));
        try{await task.cancel();throw Error("unexpected cancel");}catch(e){if(!(e instanceof AccessDeniedError))throw e;}
        const sub=task.events.subscribe();
        for await (const event of sub) {
            check(event.type==="status" && typeof event.toMessage==="undefined","first");
            break;
        }
        check((await sub.next()).done && task.status==="created","break");
    "#).await
}

#[tokio::test]
async fn event_to_message_keeps_attachment_bytes_separate() -> Result<()> {
    let source = CONFIG.replace(
        r#"capabilities=["agent","volume"]"#,
        r#"capabilities=["agent","volume","message","codec"]"#,
    );
    run_with(&source,r#"
        const data=new Uint8Array([5,6,7]);
        const task=a.tasks.create(Task.builder().setMessage([
            {type:"text",text:"hi"},{type:"image",mimeType:"image/png",data}
        ]).build());
        data[0]=0;
        const event=task.events.find({filter:e=>e.type==="message"})[0];
        const envelope=task.events.get(event.id).toMessage();
        const meta=Codec.unmarshal(envelope.getField("meta"));
        const msg=Codec.unmarshal(envelope.getField("data")).message;
        const part=msg.content[1];
        check(meta.id===event.id && meta.taskId===task.id && meta.type==="message","envelope");
        check(msg.id===task.messages.find()[0].id && part.mimeType==="image/png" &&
            envelope.getField(part.field).toUint8Array()[0]===5 && !("getField" in event),"attachment");
    "#).await
}

#[tokio::test]
async fn wait_timeout_leaves_task_open_and_cancel_wakes_all_waiters() -> Result<()> {
    run_with(&publishing(),r#"
        const task=a.tasks.create(Task.builder().setMessage("Hello").build());
        check(task.result===undefined && task.error===undefined,"pending");
        for (const opts of [{timeout:-1},{timeout:1.5},{timeout:"1"},{other:10},null]) {
            try { await task.wait(opts); throw Error("invalid timeout"); }
            catch(e) { if(!(e instanceof TypeError)) throw e; }
        }
        try { await task.wait({timeout:1}); throw Error("missing timeout"); }
        catch(e) { if(!(e instanceof TimeoutError) || e.code!=="TASK_WAIT_TIMEOUT") throw e; }
        check(task.status==="created" && task.events.find().length===2,"timeout changed task");
        const saved=a.tasks.get(task.id);
        const first=task.wait(), second=saved.wait({});
        await task.cancel();
        check(await first===task && await second===saved && await task.wait({timeout:0})===task,"identity");
        check(task.status==="canceled" && task.result===undefined && task.error===undefined,"canceled");
    "#).await
}

#[tokio::test]
async fn limits_are_inherited_and_full_journal_keeps_terminal_events() -> Result<()> {
    let source = publishing().replace(
        "[agent.context]",
        "[agent.limits]\nmax_steps=7\nmax_events=6\n[agent.context]",
    );
    run_with(&source,r#"
        const build=limits=>Task.builder().setMessage("Hi").setLimits(limits).build();
        for(const value of [null,[],{maxSteps:-1},{maxTokens:1.2},{timeoutMs:"10"},{maxQueueSize:9}])
            expect(TypeError,()=>build(value));
        expect(AccessDeniedError,()=>a.tasks.create(build({maxSteps:8})));
        check(!a.tasks.find().length && !a.contexts.find().length,"atomic");
        const t=a.tasks.create(build({maxTokens:120, maxToolCalls:0}));
        check(t.limits.maxSteps===7 && t.limits.timeoutMs===300000 && Object.isFrozen(t.limits),"limits");
        check(t.window===undefined && t.remaining.tokens===120 && t.remaining.toolCalls===0 && t.usage.steps===0 &&
            Object.isFrozen(t.usage.tree) && Object.isFrozen(t.remaining),"initial");
        expect(AccessDeniedError,()=>t.subtasks.create(build({maxTokens:121})));
        const child=t.subtasks.create(build({maxSteps:2}));
        check(child.limits.maxTokens===120 && child.remaining.steps===2,"child");
        t.emit("progress",1);
        const waiting=t.wait();
        try { t.emit("progress",2); throw Error("missing limit"); }
        catch(e) { if(!(e instanceof AgentError) || e.code!=="STORAGE_LIMIT") throw e; }
        check(await waiting===t && t.status==="failed" && t.error.code==="STORAGE_LIMIT","failed");
        check(t.events.find().map(e=>e.type).join()==="status,message,progress,limitReached,error,status","events");
        check(child.status==="canceled" && t.result===undefined,"tree");
    "#).await
}

#[test]
fn invalid_agent_limits_fail_configuration() {
    for setting in [
        "max_steps=0",
        "timeout='0ms'",
        "input_timeout='0ms'",
        "max_events=4",
        "max_tool_result_size='127B'",
        "max_concurrent_tasks=0",
        "max_queue_size=0",
        "queue_overflow='wait'",
        "max_tokens=-1",
        "unknown=1",
    ] {
        let source = CONFIG.replace(
            "[agent.context]",
            &format!("[agent.limits]\n{setting}\n[agent.context]"),
        );
        if let Ok(config) = toml::from_str::<ConfigFile>(&source) {
            assert!(config.resolve(".".as_ref()).is_err(), "{setting}");
        }
    }
}

#[tokio::test]
async fn submit_pause_resume_and_cancel_keep_the_same_record() -> Result<()> {
    run_with(&publishing(),r#"
        const request=Task.builder().setMessage("Hi").build();
        const t=a.tasks.create(request);
        const saved=a.tasks.get(t.id);
        expect(TypeError,()=>a.run(request));
        expect(AccessDeniedError,()=>b.run(t));
        check(t.status==="created" && t.executorId===undefined,"owner");
        check(a.run(t)===t && saved.status==="submitted" && saved.executorId==="a","submit");
        expect(AgentError,()=>a.run(saved));
        const waiting=t.wait();
        await saved.pause();
        check(await waiting===t && t.status==="paused" && t.startedAt===undefined && !t.finishedAt,"pause");
        check((await t.wait())===t,"already paused");
        await t.resume();
        check(saved.status==="submitted" && t.messages.find().length===1,"resume");
        const first=[];
        for await(const e of t.events)first.push(e);
        check(first.length===4 && first[3].data.status==="paused","first segment");
        const next=t.events.subscribe({after:first[3].id});
        await saved.cancel();
        check((await next.next()).value.data.status==="submitted" &&
              (await next.next()).value.data.status==="canceled" && (await next.next()).done,"continuation");
        for(const command of [()=>t.pause(),()=>t.resume()]) {
            try {await command();throw Error("reopened");}
            catch(e){if(!(e instanceof AgentError) || e.code!=="TASK_INVALID_STATE")throw e;}
        }
        expect(AgentError,()=>a.run(t));
        check(t.events.find().length===6,"duplicate transitions");
    "#).await
}

#[tokio::test]
async fn control_permissions_and_journal_reserve() -> Result<()> {
    run(r#"
        const t=a.tasks.create(Task.builder().setMessage("Hi").build());
        a.run(t);
        for(const command of [()=>t.pause(),()=>t.resume(),()=>t.send({message:"x"})]) {
            try {await command();throw Error("expected denial");}
            catch(e){if(!(e instanceof AccessDeniedError)) throw e;}
        }
        const small=a.tasks.create(Task.builder().setMessage("Hi").setLimits({maxEvents:5}).build());
        expect(AgentError,()=>a.run(small));
        check(small.status==="failed" && small.executorId===undefined && small.error.code==="STORAGE_LIMIT" &&
            small.events.find().length===5,"atomic admission");
    "#).await
}

#[tokio::test]
async fn temporary_agents_share_capacity_but_not_queues() -> Result<()> {
    let source = publishing().replace("\"emit\",\"manage\"", "\"emit\",\"manage\",\"fork\"")
        + "\n[runtime]\nmax_temporary_agents=2\n";
    run_with(&source,r#"
        async function failure(code,f) {
            try { await f(); throw Error("missing "+code); }
            catch(e) { if(!(e instanceof AgentError) || e.code!==code) throw e; }
        }
        await failure("AGENT_PERSISTENT",()=>a.dispose());
        expect(AccessDeniedError,()=>b.fork());
        const child=a.fork({instruction:"child"});
        Access.current().require("agent:"+child.id, "manage");
        check(!Access.current().can("agent:"+child.id,"send"),"inherited restriction");
        check(child.instruction==="child" && child.parent===a && child.model===a.model && child.id!==a.id,"fork");
        expect(ReferenceError,()=>Agent.get(child.id));
        check(!a.find().some(x=>x.id===child.id) && a.children.get(child.id).parent===a,"visibility");
        const nested=child.fork();
        await failure("AGENT_BUSY",()=>child.dispose());
        const copy=Agent.builder().from(a).setInstruction("copy");
        await failure("TEMPORARY_AGENT_LIMIT",()=>copy.build());
        await Promise.all([nested.dispose(),nested.dispose()]);
        const independent=copy.build();
        check(!independent.parent && independent.instruction==="copy" && independent.id!==nested.id,"independent");
        const request=Task.builder().setMessage("Hi").build();
        const t=child.tasks.create(request);
        await failure("AGENT_BUSY",()=>child.dispose());
        child.run(t);
        check(child.stats.queued===1 && a.stats.queued===0 && independent.stats.queued===0,"queues");
        await t.pause();
        check(child.stats.queued===0,"paused");
        await t.resume();
        check(a.children.get(child.id).stats.queued===1,"resumed");
        await t.cancel();
        check(child.stats.queued===0,"canceled");
        await child.dispose();
        check(a.children.find().length===0 && t.status==="canceled" && t.events.find().length===6,"history");
        await failure("AGENT_DISPOSED",()=>child.tasks.create(request));
        await failure("AGENT_DISPOSED",()=>child.run(t));
        await failure("AGENT_DISPOSED",()=>child.fork());
        await independent.dispose();
    "#).await
}

#[tokio::test]
async fn forks_copy_descriptions_without_granting_authority() -> Result<()> {
    let source = publishing()
        .replace("\"emit\",\"manage\"", "\"emit\",\"manage\",\"fork\"")
        .replace(
            "id=\"b\"\nmodel=\"chat\"\ninstruction=\"Help\"",
            "id=\"b\"\nmodel=\"chat\"\ninstruction=\"Other\"",
        )
        .replace(
            "[[instance.scheduler]]",
            r#"
[[instance.access.agent]]
id="specialist"
actions=["view"]
[[instance.access.model]]
id="private"
actions=["run"]
[[instance.scheduler]]"#,
        )
        .replace(
            "[[role.tool]]",
            r#"
[[role.model]]
id="plain"
actions=["run"]
[[role.tool]]"#,
        )
        + r#"
[[model]]
id="plain"
engine="openai-chat"
model="text"
base_url="https://example.invalid/v1/"
max_context_tokens=2048
[model.capabilities]
tools=false
[[model]]
id="private"
engine="openai-chat"
model="restricted"
base_url="https://example.invalid/v1/"
[[agent]]
id="specialist"
model="private"
instruction="Secret"
[[agent.access.model]]
id="private"
actions=["run"]
"#;
    run_with(&source,r#"
        const child=a.fork(b);
        check(child.instruction==="Other" && child.tools.length===0 && child.parent===a,"template");
        expect(AccessDeniedError,()=>child.fork({tools:["stock"]}));
        const nested=child.fork(a);
        check(nested.tools.length===0 && nested.instruction==="Help","no expansion");
        expect(AccessDeniedError,()=>nested.tasks.create(Task.builder().setMessage("Hi").setTools(["stock"]).build()));
        await nested.dispose();
        await child.dispose();
        expect(TypeError,()=>a.fork({tools:null}));
        expect(TypeError,()=>a.fork({tools:["stock","stock"]}));
        expect(TypeError,()=>a.fork({model:"plain"}));
        expect(AccessDeniedError,()=>a.fork({model:"private"}));
        expect(AccessDeniedError,()=>a.fork(Agent.get("specialist")));
        expect(TypeError,()=>a.fork({id:"override"}));
        check(a.children.find().length===0,"no partial forks");
        const selected=a.fork({model:"plain",tools:[]});
        check(selected.model==="plain" && selected.tools.length===0,"model override");
        await selected.dispose();
        const draft=Agent.builder().from(a).setModel("plain").setTools([]);
        for(const name of ["","*","temporary-1"]) expect(TypeError,()=>draft.setId(name));
        expect(AgentError,()=>draft.setId("a").build());
        const agent=draft.setId("named").build();
        check(agent.id==="named" && agent.model==="plain" && !agent.parent,"independent");
        expect(ReferenceError,()=>Agent.get("named"));
        expect(AgentError,()=>draft.build());
        await agent.dispose();
        expect(AgentError,()=>draft.build());
        expect(AgentError,()=>a.fork(agent));
        check(a.tools.length===1 && a.model==="chat","parent unchanged");
    "#).await
}

#[tokio::test]
async fn zero_temporary_limit_keeps_configured_agent() -> Result<()> {
    let source = publishing().replace("\"emit\",\"manage\"", "\"emit\",\"manage\",\"fork\"")
        + "\n[runtime]\nmax_temporary_agents=0\n";
    run_with(&source,r#"
        try {a.fork();throw Error("accepted");}catch(e){if(e.code!=="TEMPORARY_AGENT_LIMIT")throw e;}
        check(a.children.find().length===0 && Agent.get("a").id==="a","persistent");
    "#).await
}

#[tokio::test]
async fn queue_rejects_new_work_but_allows_continuation() -> Result<()> {
    let source=publishing().replace("[agent.context]","[agent.limits]\nmax_concurrent_tasks=2\nmax_queue_size=1\nqueue_overflow='reject'\n[agent.context]");
    run_with(&source,r#"
        const ctx=a.contexts.create(Context.builder().setConcurrency("sequential").build());
        const create=()=>ctx.tasks.create(Task.builder().setMessage("Hi").build());
        await a.pause();
        const t=a.run(create());
        check(a.stats.queued===1 && a.stats.available===0,"paused agent");
        const rejected=a.run(create());
        check((await rejected.wait())===rejected && rejected.status==="rejected" &&
            rejected.error.code==="QUEUE_FULL" && rejected.startedAt===undefined && a.stats.queued===1,"full");
        await t.pause();
        const queued=a.run(create());
        check(a.stats.paused===1 && a.stats.queued===1,"paused task");
        await t.resume();
        check(t.status==="submitted" && a.stats.queued===2,"continuation");
        await a.resume();
        check(a.stats.available===2 && a.stats.waiting===0,"slots");
        await t.cancel();
        await queued.cancel();
        check(a.stats.queued===0,"canceled");
    "#).await
}

#[tokio::test]
async fn reject_context_and_agent_drain_preserve_existing_work() -> Result<()> {
    run_with(&publishing(),r#"
        const ctx=a.contexts.create(Context.builder().setConcurrency("reject").build());
        const create=()=>ctx.tasks.create(Task.builder().setMessage("Hi").build());
        const ready=create();
        const t=a.run(create());
        await t.pause();
        a.run(ready);
        check(ready.status==="rejected" && ready.error.code==="CONTEXT_BUSY","context");
        let drained=false;
        const drain=a.drain().then(()=>{drained=true;});
        const late=a.run(create());
        check(late.status==="rejected" && late.error.code==="AGENT_DRAINING","closed immediately");
        await t.resume();
        check(!drained && t.status==="submitted","drain waiting");
        await t.cancel();
        await drain;
        const closed=a.run(create());
        check(drained && closed.status==="rejected" && closed.error.code==="AGENT_DRAINING","closed");
        for (const action of ["resume","pause","drain"]) {
            try {await b[action](); throw Error("unexpected access");}catch(e){if(!(e instanceof AccessDeniedError))throw e;}
        }
    "#).await
}

#[test]
fn invalid_agent_window_fails_configuration() {
    for setting in [
        "max_tokens=0",
        "max_tokens=101",
        "reserve_tokens=100",
        "reserve_tokens=0",
        "compact_target=0.8",
        "compact_threshold=1.1",
        "compact_target=nan",
        "strategy='unknown'",
    ] {
        let source = CONFIG
            .replace("[[model]]", "[[model]]\nmax_context_tokens=100")
            .replace("[agent.context]", &format!("[agent.context]\n{setting}"));
        if let Ok(config) = toml::from_str::<ConfigFile>(&source) {
            assert!(config.resolve(".".as_ref()).is_err(), "{setting}");
        }
    }
}

#[tokio::test]
async fn agent_loop_calls_stock_once_and_resumes_with_the_result() -> Result<()> {
    use http::{Router, Server, routing::post};
    use serde_json::{Value, json};
    let (tx, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let route = post(move |body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        tx.send(request.clone()).unwrap();
        let input = &request["messages"][1]["content"];
        if input == "malformed" {
            return json!({"choices":[]}).to_string();
        }
        let (finish, message) = if input == "stock"
            && request["messages"].as_array().unwrap().len() == 2
        {
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
            (
                "tool_calls",
                json!({"role":"assistant","content":null,"tool_calls":[
                    {"type":"function","id":"provider-1","function":{"name":"check_stock","arguments":r#"{"sku":"A-17"}"#}}
                ]}),
            )
        } else {
            if input == "slow" {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            }
            ("stop", json!({"role":"assistant","content":"37"}))
        };
        json!({"choices":[{"finish_reason":finish,"message":message}],
            "usage":{"prompt_tokens":12,"completion_tokens":3,"total_tokens":15}})
        .to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let source = publishing()
        .replace(
            "https://example.invalid",
            &format!("http://{}", server.local_addr()),
        )
        .replace("stock", "check_stock")
        .replace(
            "module=\"app\"\nhandler=\"unused\"",
            "module=\"inventory\"\nhandler=\"checkStock\"",
        )
        .replace(
            "[agent.context]",
            "[agent.limits]\nmax_concurrent_tasks=1\n[agent.context]",
        )
        + "\n[[module]]\nname=\"inventory\"\nentrypoint=\"inventory.js\"\n";
    let result=run_project(&source,r#"
        const launch=(msg,limits={})=>a.run(a.tasks.create(Task.builder().setMessage(msg).setLimits(limits).build()));
        async function started(t) {
            for await(const e of t.events) if(e.type==="modelStart")return;
            throw Error("missing modelStart");
        }
        const t=launch("stock");
        await started(t);
        await t.pause();
        check(t.status==="paused" && t.usage.toolCalls===1 && a.stats.available===1,"safe point");
        const other=launch("other");
        await other.wait();
        check(other.status==="completed","released slot");
        await t.resume();
        await t.wait();
        check(t.status==="completed" && t.result.message.content==="37" && t.messages.find().length===2,"reply");
        const events=type=>t.events.find({filter:e=>e.type===type}).map(e=>e.data);
        const [call]=events("toolCall"),[result]=events("toolResult");
        check(events("toolCall").length===1 && events("toolResult").length===1 &&
            result.callId===call.callId && result.toolCallId==="provider-1" && result.result.count===37,"one call");
        const requests=events("modelStart");
        check(requests.length===2 && call.requestId===requests[0].requestId && requests[0].requestId!==requests[1].requestId &&
            t.usage.steps===2 && t.usage.totalTokens===30 && t.window.estimated && events("final").length===1,"usage");
        const plain=launch("stock");
        await plain.wait();
        check(plain.result.message.content==="37" && plain.usage.toolCalls===1 &&
            plain.events.find({filter:e=>e.type==="final"}).length===1,"wait without subscription");
        const limited=launch("stock",{maxToolCalls:0});
        await limited.wait();
        check(limited.error.code==="TOOL_CALL_LIMIT" && limited.usage.toolCalls===0,"tool budget");
        const malformed=launch("malformed");
        await malformed.wait();
        check(malformed.status==="failed" && malformed.error.code==="MODEL_INVALID_RESPONSE","model failure");
        const slow=launch("slow",{timeoutMs:80});
        await slow.wait();
        check(slow.status==="failed" && slow.error.code==="TIME_LIMIT","deadline");
        const canceled=launch("slow");
        await started(canceled);
        await canceled.cancel();
        const last=launch("last");
        await last.wait();
        check(last.status==="completed" && canceled.status==="canceled" && !canceled.result,"cancel");
    "#,Some(include_str!("../../../examples/project/llm/inventory.js"))).await;
    server.stop().await?;
    result?;
    let first = requests.try_recv()?;
    assert_eq!(first["tools"][0]["function"]["name"], "check_stock");
    assert_eq!(requests.try_recv()?["messages"][1]["content"], "other");
    let follow = requests.try_recv()?;
    assert_eq!(follow["messages"][2]["tool_calls"][0]["id"], "provider-1");
    assert_eq!(follow["messages"][3]["tool_call_id"], "provider-1");
    assert_eq!(
        serde_json::from_str::<Value>(follow["messages"][3]["content"].as_str().unwrap())?,
        json!({"sku":"A-17","count":37})
    );
    Ok(())
}

fn with_audit(source: String) -> String {
    source
        .replace(
            "[[role.model]]",
            "[[role.channel]]\nid='audit'\nactions=['send','recv']\n[[role.model]]",
        )
        .replace(
            "capabilities=[\"agent\",\"volume\"]",
            "capabilities=['agent','volume','channel']",
        )
        + "\n[[channel]]\nid='audit'\ncapacity=16\npublish=true\n"
}

#[tokio::test]
async fn request_input_preserves_tool_order_and_expires_without_a_reader() -> Result<()> {
    use http::{Router, Server, routing::post};
    use serde_json::{Value, json};
    let (tx, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let route = post(move |body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let messages = &request["messages"];
        let input = &messages[1]["content"];
        let (reason, reply) = if messages.as_array().unwrap().len() == 2 && input != "other" {
            let call = |id: &str, name: &str, args: Value| {
                json!({
                    "type":"function","id":id,"function":{"name":name,"arguments":args.to_string()}
                })
            };
            let calls = if input == "blocked" {
                vec![
                    call("s", "stock", json!({"sku":"blocked"})),
                    call("q", "request_input", json!({"question":"blocked"})),
                ]
            } else {
                vec![
                    call("s1", "stock", json!({"sku":"A-17"})),
                    call(
                        "q1",
                        "request_input",
                        json!({"question":"Where?","options":["A","B"]}),
                    ),
                    call("q2", "request_input", json!({"question":"When?"})),
                    call("s2", "stock", json!({"sku":"A-17"})),
                ]
            };
            (
                "tool_calls",
                json!({"role":"assistant","content":null,"tool_calls":calls}),
            )
        } else {
            ("stop", json!({"role":"assistant","content":"done"}))
        };
        tx.send(request).unwrap();
        json!({"choices":[{"finish_reason":reason,"message":reply}]}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let source = publishing()
        .replace(
            "https://example.invalid",
            &format!("http://{}", server.local_addr()),
        )
        .replace(
            "module=\"app\"\nhandler=\"unused\"",
            "module=\"inventory\"\nhandler=\"checkStock\"",
        )
        .replace("tools=[\"stock\"]", "tools=[\"stock\",\"request_input\"]")
        .replace(
            "[agent.context]",
            "[agent.hooks]\nbefore_tool=[{module='inventory',handler='guard'}]\nafter_tool=[{module='inventory',handler='audit',capabilities=['channel']}]\n[agent.limits]\ninput_timeout='3s'\nmax_concurrent_tasks=1\n[agent.context]",
        )
        .replace("\"emit\",\"manage\"", "\"emit\",\"manage\",\"send\"")
        .replace(
            "[[role.model]]",
            "[[role.tool]]\nid=\"request_input\"\nactions=[\"view\",\"call\"]\n[[role.model]]",
        )
        + "\n[[module]]\nname=\"inventory\"\nentrypoint=\"inventory.js\"\n";
    let source = with_audit(source);
    let inventory = include_str!("../../../examples/project/llm/inventory.js").to_owned()
        + r#"
        export async function audit(call) {
            if (call.tool.id!=="request_input") return;
            const key=call.callId+"-"+call.outcome+"-"+(call.result??call.error.code);
            await Channel.get("audit").send(Message.builder().setField(key,Bytes.copyFrom(new Uint8Array([1]))).build());
        }
        export async function guard(call) {
            if(call.agent.id!=="a" || call.task.id!==call.executionId || !call.task.id ||
                call.subject!=="agent:a" || !Object.isFrozen(call.agent)) throw Error("identity");
            if(call.tool.id==="request_input" && !Object.isFrozen(call.arguments.options)) throw Error("options");
            if((call.arguments.sku ?? call.arguments.question)==="blocked") return call.deny("private reason");
            return call.allow();
        }
    "#;
    let result=run_project(&source,r#"
        const launch=(name,limits={})=>a.run(a.tasks.create(Task.builder().setMessage(name).setLimits(limits).build()));
        const events=(task,kind)=>task.events.find({filter:e=>e.type===kind}).map(e=>e.data);
        const audit=Channel.get("audit");
        const t=launch("ask",{maxSteps:2,maxToolCalls:4});
        await t.wait();
        const [q]=events(t,"inputRequired");
        check(t.status==="inputRequired" && q.question==="Where?" && q.options.join()==="A,B" &&
            q.toolCallId==="q1" && q.expiresAt>0 && t.limits.inputTimeoutMs===3000,"first question");
        check(a.stats.waiting===1 && a.stats.available===1 && t.usage.toolCalls===2,"free slot");
        const left=t.remaining.timeMs;
        check(left>0 && left<t.limits.timeoutMs,"active time charged");
        const other=a.run(a.tasks.create(Task.builder().setMessage("other").setTools([]).build()));
        await other.wait();
        check(other.status==="completed" && t.remaining.timeMs===left,"input wait is free");
        await t.send({message:"A"});
        await t.wait();
        check(t.remaining.timeMs<=left,"resume retained budget");
        check((await audit.recv()).getField(q.callId+"-success-A"),"first answer observed");
        const second=events(t,"inputRequired")[1];
        check(t.status==="inputRequired" && second.question==="When?" && second.callId!==q.callId &&
            second.requestId===q.requestId && t.usage.steps===1,"second question");
        try {await t.send({message:"late",callId:q.callId});throw Error("accepted wrong question");}
        catch(e){if(e.code!=="TASK_INVALID_STATE")throw e;}
        check(t.status==="inputRequired" && events(t,"toolResult").length===2,"stale reply");
        await t.send({message:"now",callId:second.callId});
        await t.wait();
        check(t.status==="completed" && t.usage.steps===2 && t.usage.toolCalls===4 &&
            t.messages.find().map(m=>m.content).join()==="ask,A,now,done","no duplicate");
        check((await audit.recv()).getField(second.callId+"-success-now"),"second answer observed");
        const results=events(t,"toolResult");
        check(results.map(r=>r.toolCallId).join()==="s1,q1,q2,s2" &&
            results[1].callId===q.callId && results[2].callId===second.callId,"tool ids");
        const blocked=launch("blocked");
        await blocked.wait();
        const denied=events(blocked,"toolResult");
        check(blocked.status==="completed" && !events(blocked,"inputRequired").length &&
            !events(blocked,"toolResultUnknown").length && denied.length===2 &&
            denied.every(r=>r.result.error.code==="TOOL_ACCESS_DENIED") &&
            !JSON.stringify(blocked.events.find()).includes("private reason"), "policy");
        check((await audit.recv()).getField(denied[1].callId+"-denied-TOOL_ACCESS_DENIED"),"denied input");
        const expired=launch("expire",{inputTimeoutMs:50});
        await a.drain();
        check(expired.status==="expired" && expired.error.code==="TASK_EXPIRED" &&
            events(expired,"toolCall").length===2 && !expired.result,"expiry");
        const expiry=events(expired,"inputRequired")[0];
        check((await audit.recv()).getField(expiry.callId+"-canceled-TOOL_CANCELLED"),"expired input");
        try {await expired.send({message:"late"});throw Error("accepted late reply");}
        catch(e){if(e.code!=="TASK_INVALID_STATE")throw e;}
    "#,Some(&inventory)).await;
    server.stop().await?;
    result?;
    assert_eq!(
        requests.try_recv()?["tools"][1]["function"]["name"],
        "request_input"
    );
    assert!(requests.try_recv()?.get("tools").is_none());
    let follow = requests.try_recv()?;
    let messages = follow["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 7);
    assert_eq!(
        messages[4],
        json!({"role":"tool","tool_call_id":"q1","content":"A"})
    );
    assert_eq!(
        messages[5],
        json!({"role":"tool","tool_call_id":"q2","content":"now"})
    );
    assert_eq!(requests.try_recv()?["messages"][1]["content"], "blocked");
    let follow = requests.try_recv()?;
    for index in [3, 4] {
        assert_eq!(
            follow["messages"][index]["content"],
            r#"{"error":{"code":"TOOL_ACCESS_DENIED"}}"#
        );
    }
    assert_eq!(requests.try_recv()?["messages"][1]["content"], "expire");
    assert!(requests.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn request_input_needs_explicit_tool_access() -> Result<()> {
    let source = CONFIG.replace("tools=[\"stock\"]", "tools=[\"stock\",\"request_input\"]");
    run_with(
        &source,
        r#"
        check(a.tools.join()==="stock","hidden built-in");
        const request=Task.builder().setMessage("ask").setTools(["request_input"]).build();
        expect(AccessDeniedError,()=>a.tasks.create(request));
    "#,
    )
    .await?;
    let collision = CONFIG.replace("stock", "request_input");
    assert!(
        toml::from_str::<ConfigFile>(&collision)?
            .resolve(".".as_ref())
            .is_err()
    );
    Ok(())
}

async fn stream_server() -> Result<http::Server> {
    use futures_util::{StreamExt, stream};
    use http::{Router, Server, body::Body, routing::post};
    use serde_json::{Value, json};

    let route = post(|body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(request["stream"], true);
        assert_eq!(request["stream_options"]["include_usage"], true);
        let prompt = &request["messages"][1]["content"];
        let chunk = |text: &str, finish: Value| {
            format!(
                "data: {}\n\n",
                json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":finish}]})
            )
        };
        let first = chunk("Привет", Value::Null);
        if prompt == "stall" {
            return Body::from_stream(
                stream::once(async move { Ok::<_, std::io::Error>(first) })
                    .chain(stream::pending()),
            );
        }
        if prompt == "broken" {
            return Body::from(first);
        }
        let start = if prompt == "flood" {
            chunk("x", Value::Null).repeat(100)
        } else {
            first
        };
        let finish = if prompt == "invalid" {
            "private text"
        } else {
            "stop"
        };
        Body::from(
            start
                + &chunk("!", json!(finish))
                + "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}}\n\ndata: [DONE]\n\n",
        )
    });
    Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await
    .map_err(Into::into)
}

#[tokio::test]
async fn agent_stream_keeps_deltas_live_and_readers_independent() -> Result<()> {
    let server = stream_server().await?;
    let source = publishing()
        .replace(
            "https://example.invalid",
            &format!("http://{}", server.local_addr()),
        )
        .replace("[[model]]", "[[model]]\nstream=true");
    let result=run_with(&source,r#"
        const make=(input,limits={})=>a.tasks.create(Task.builder().setMessage(input).setLimits(limits).build());
        const stalled=make("stall");
        const stream=stalled.events.subscribe();
        a.run(stalled);
        let first;
        while(!first) {
            const item=await stream.next();
            check(!item.done,"no live delta");
            if(item.value.type==="delta") first=item.value;
        }
        check(first.data.text==="Привет" && stalled.status==="working","before generation ends");
        expect(ReferenceError,()=>stalled.events.get(first.id));
        expect(ReferenceError,()=>stalled.events.subscribe({after:first.id}));
        const t=make("hi",{maxEvents:9});
        const fast=t.events.subscribe(),other=t.events.subscribe();
        const flood=make("flood",{maxEvents:9});
        const slow=flood.events.subscribe();
        const saved=(await slow.next()).value.id;
        const reading=(async () => {
            let text="";
            for await(const e of flood.events) if(e.type==="delta") text+=e.data.text;
            return text;
        })();
        a.run(flood);
        a.run(t);
        const live=[];
        for await(const e of fast)live.push(e);
        check(stalled.status==="working" && t.status==="completed","concurrent");
        const start=live.find(e=>e.type==="modelStart");
        const parts=live.filter(e=>e.type==="delta");
        check(parts.length===2 && parts.every(e=>e.data.requestId===start.data.requestId) &&
            parts[0].id!==parts[1].id && parts.map(e=>e.data.text).join("")==="Привет!","ordered text");
        check(live.map(e=>e.type).join()==="status,message,status,status,modelStart,delta,delta,usage,message,status,final","order");
        check(t.result.message.content==="Привет!" && t.usage.totalTokens===5 && t.messages.find().length===2 &&
            t.events.find().length===9 && !t.events.find().some(e=>e.type==="delta"),"journal");
        const ids=[];
        for await(const e of other)ids.push(e.id);
        check(ids.join()===live.map(e=>e.id).join(),"independent readers");
        await stalled.cancel();
        const interrupted=(await stream.next()).value;
        check(interrupted.type==="usage" && interrupted.data.requestId===first.data.requestId &&
            interrupted.data.incomplete && interrupted.data.totalTokens===null &&
            stalled.usage.incomplete,"cancel usage");
        check((await stream.next()).value.data.status==="canceled" && (await stream.next()).done,"cancel live");
        await flood.wait();
        check(flood.result.message.content==="x".repeat(100)+"!","reader does not block result");
        check(await reading===flood.result.message.content,"active reader keeps up with batch");
        try {await slow.next();throw Error("missing lag error");}
        catch(e){if(!(e instanceof AgentError) || e.code!=="EVENT_STREAM_OVERFLOW")throw e;}
        check((await slow.next()).done,"closed after overflow");
        const replay=[];
        for await(const event of flood.events.subscribe({after:saved}))replay.push(event.type);
        check(replay.length===8 && replay.at(-1)==="final" && !replay.includes("delta"),"durable replay");
        const limited=a.run(make("limited",{maxOutputTokens:1}));
        await limited.wait();
        check(limited.error.code==="TOKEN_LIMIT" && !limited.result,"stream usage limit");
        const broken=a.run(make("broken"));
        await broken.wait();
        check(broken.error.code==="MODEL_STREAM_INTERRUPTED" && !broken.result && broken.messages.find().length===1,"partial stream");
    "#).await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn model_hooks_wrap_the_whole_stream_and_queue_cancellation() -> Result<()> {
    let server = stream_server().await?;
    let source = with_audit(
        publishing()
            .replace(
                "https://example.invalid",
                &format!("http://{}", server.local_addr()),
            )
            .replace("[[model]]", "[[model]]\nstream=true\napi_key='test-secret'")
            .replace(
                "[agent.context]",
                r#"[agent.hooks]
before_model=[{module="inventory",handler="agent",capabilities=["channel"]}]
after_model=[{module="inventory",handler="agent",capabilities=["channel"]}]
[agent.task_hooks]
before_model=[{module="inventory",handler="guard",capabilities=["channel"]}]
after_model=[{module="inventory",handler="audit",capabilities=["channel"]}]
[agent.context]"#,
            )
            + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n",
    );
    let result=run_project(&source,r#"
        const guard={module:"inventory",handler:"guard"};
        const audit={module:"inventory",handler:"audit"};
        const trace=Channel.get("audit");
        const builder=Task.builder().setMessage("private text");
        for (const invalid of [builder.onAfterModel(guard),Task.builder().setMessage("x").onBeforeTool(guard)])
            expect(AccessDeniedError,()=>a.tasks.create(invalid.build()));
        check(!a.tasks.find().length,"invalid selection");
        const selected=Task.builder().setMessage("private text").onBeforeModel(guard).onAfterModel(audit);
        expect(TypeError,()=>selected.onBeforeModel(guard));
        const t=a.run(a.tasks.create(selected.build()));
        await t.wait();
        const id=t.events.find().find(e=>e.type==="modelStart").data.requestId;
        check(t.result.message.content==="Привет!" && t.usage.totalTokens===5,"result");
        for(const key of ["before-"+id,"guard","audit","success-"+id])
            check(trace.tryRecv()?.getField(key),key);
        check(!trace.tryRecv(),"extra hook");
        const invalid=a.run(a.tasks.create(Task.builder().setMessage("invalid").build()));
        await invalid.wait();
        const badId=invalid.events.find().find(e=>e.type==="modelStart").data.requestId;
        check(invalid.error.code==="MODEL_INVALID_RESPONSE" && invalid.usage.totalTokens===5 &&
            trace.tryRecv()?.getField("before-"+badId) && trace.tryRecv()?.getField("error-"+badId),"invalid response");
        const stalled=a.tasks.create(Task.builder().setMessage("stall").build());
        const stream=stalled.events.subscribe();
        a.run(stalled);
        for await(const e of stream) if(e.type==="delta") {
            check(trace.tryRecv()?.getField("before-"+e.data.requestId),"before cancellation");
            await stalled.cancel();
            check((await trace.recv()).getField("canceled-"+e.data.requestId),"cancel observer");
            break;
        }
        check(stalled.status==="canceled","stopped");
    "#,Some(r#"
        async function mark(key) {
            await Channel.get("audit").send(Message.builder().setField(key,Bytes.copyFrom(new Uint8Array([1]))).build());
        }
        export function agent(c) {
            if(c.task.id!==c.executionId || c.subject!==Access.current().executor.id ||
               c.agent.id!=="a" || c.model.id!=="chat" || c.step!==1 || !c.stream ||
               c.messageCount!==2 || c.toolCount!==1 || !(c.maxTokens>0) ||
               !Object.isFrozen(c.model) || !Object.isFrozen(c) ||
               /private text|Привет|Help|stock|test-secret/.test(JSON.stringify(c))) throw Error("snapshot");
            if(c.name==="beforeModel") return mark("before-"+c.requestId);
            if(c.name!=="afterModel" || !c.started) throw Error("after");
            if(c.outcome==="canceled" && c.error.code!=="MODEL_CANCELLED") throw Error("cancel");
            return mark(c.outcome+"-"+c.requestId);
        }
        export async function guard(c) {
            if(c.respond || c.requestApproval) throw Error("tool decisions");
            await mark("guard");
            return c.allow();
        }
        export async function audit(c) {
            if(!Object.isFrozen(c.result.usage) || c.result.usage.totalTokens!==5 ||
               c.result.toolCallCount!==0 || c.result.finishReason!=="stop") throw Error("stats");
            await mark("audit");
            throw Error("observer failure");
        }
    "#)).await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn model_hooks_wrap_retries_and_can_deny_before_http() -> Result<()> {
    use http::{
        Router, Server,
        http::{HeaderMap, StatusCode},
        routing::post,
    };
    let (tx, mut calls) = tokio::sync::mpsc::unbounded_channel();
    let route = post(move |headers: HeaderMap, body: String| async move {
        assert_eq!(headers["authorization"], "Bearer test-secret");
        let request: serde_json::Value = serde_json::from_str(&body).unwrap();
        let status = if request["messages"][1]["content"] == "busy" {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::FORBIDDEN
        };
        tx.send(status).unwrap();
        (status, "private provider diagnostics")
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let source = with_audit(CONFIG
        .replace(
            "https://example.invalid",
            &format!("http://{}", server.local_addr()),
        )
        .replace(
            "[[model]]",
            "[[model]]\napi_key='test-secret'\nstream=true\nretry={max_attempts=3,backoff='5ms'}",
        ).replace("[agent.context]",r#"[agent.hooks]
before_model=[{module="inventory",handler="check",capabilities=["channel"]}]
after_model=[{module="inventory",handler="observe",capabilities=["channel"],background=true}]
[agent.task_hooks]
before_model=[{module="inventory",handler="deny"}]
[agent.context]"#)
        + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n");
    let result=run_project(&source,r#"
        const trace=Channel.get("audit");
        const denied=a.run(a.tasks.create(Task.builder().setMessage("deny")
            .onBeforeModel({module:"inventory",handler:"deny"}).build()));
        await denied.wait();
        check(denied.error instanceof ModelError && denied.error.code==="MODEL_ACCESS_DENIED" &&
            !denied.events.find().some(e=>e.type==="modelStart") && !denied.error.message.includes("private"),"denied");
        check(trace.tryRecv()?.getField("before") &&
            (await trace.recv()).getField("denied-false-MODEL_ACCESS_DENIED"),"before transport");
        for(const [input,code] of [["check","MODEL_AUTH_FAILED"],["busy","MODEL_UNAVAILABLE"]]) {
            const t=a.run(a.tasks.create(Task.builder().setMessage(input).build()));
            await t.wait();
            const journal=t.events.find();
            check(t.status==="failed" && t.error instanceof ModelError &&
                t.error.code===code && t.error.details.modelId==="chat",code);
            check(t.usage.steps===1 && journal.filter(e=>e.type==="modelStart").length===1 &&
                journal.filter(e=>e.type==="error" && e.data.fatal).length===1 &&
                !journal.some(e=>["toolCall","final"].includes(e.type)),"terminal");
            check(trace.tryRecv()?.getField("before") &&
                (await trace.recv()).getField("error-true-"+code),"one pair per request");
            const visible=JSON.stringify([journal,t.error]);
            check(!visible.includes("test-secret") && !visible.includes("private provider diagnostics"),"redaction");
        }
    "#,Some(r#"
        async function mark(key) {
            await Channel.get("audit").send(Message.builder().setField(key,Bytes.copyFrom(new Uint8Array([1]))).build());
        }
        export function check(c) {return mark("before");}
        export function deny(c) {return c.deny("private reason");}
        export function observe(c) {
            if(/private|test-secret/.test(JSON.stringify(c))) throw Error("leak");
            return mark(c.outcome+"-"+c.started+"-"+c.error.code);
        }
    "#)).await;
    server.stop().await?;
    result?;
    assert_eq!(calls.try_recv()?, StatusCode::FORBIDDEN);
    for _ in 0..3 {
        assert_eq!(calls.try_recv()?, StatusCode::SERVICE_UNAVAILABLE);
    }
    assert!(calls.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn standalone_agent_is_private_and_limited_by_its_instance() -> Result<()> {
    run(r#"
        expect(TypeError,()=>Agent.builder().build());
        expect(AccessDeniedError,()=>Agent.builder().setModel("unknown").build());
        const draft=Agent.builder().setModel("chat").setId("helper");
        // This instance has stock ACL grants but no tools in its instance list.
        expect(AccessDeniedError,()=>draft.setTools(["stock"]).build());
        expect(AccessDeniedError,()=>draft.setTools(["request_input"]).build());
        const agent=draft.setTools([]).build();
        Access.current().require("agent:helper","run");
        check(!Access.current().can("agent:helper","invalid"),"invalid operation");
        check(!agent.parent && agent.tools.length===0 && agent.instruction==="","defaults");
        expect(ReferenceError,()=>Agent.get(agent.id));
        const child=agent.fork({instruction:"child"});
        const task=child.tasks.create(Task.builder().setMessage("Hello").build());
        await child.pause();
        child.run(task);
        await task.cancel();
        await child.dispose();
        await agent.dispose();
        check(!Access.current().can("agent:helper","run"),"disposed agent");
        check(task.status==="canceled" && task.events.find().length>0,"history");
    "#)
    .await?;
    let allowed = CONFIG
        .replace(
            "capabilities=[\"agent\",\"volume\"]",
            "capabilities=[\"agent\",\"volume\",\"tool\"]",
        )
        .replace("[[instance]]", "[[instance]]\ntools=['stock']");
    run_with(
        &allowed,
        r#"
        const draft=Agent.builder().setModel("chat").setTools(["stock"]);
        const agent=draft.build();
        check(agent.tools.join(",")==="stock","allowed tool");
        const task=agent.tasks.create(Task.builder().setMessage("Hi").setTools(["stock"]).build());
        await task.cancel();
        await agent.dispose();
    "#,
    )
    .await?;
    run_with(
        &allowed.replace("actions=[\"view\",\"call\"]", "actions=[\"view\"]"),
        r#"
        expect(AccessDeniedError,()=>Agent.builder().setModel("chat").setTools(["stock"]).build());
    "#,
    )
    .await?;
    let denied = CONFIG.replace(
        "[[instance]]\nid=\"app\"\nmodule=\"app\"\nroles=[\"worker\"]",
        "[[instance]]\nid=\"app\"\nmodule=\"app\"",
    );
    run_with(
        &denied,
        r#"
        expect(AccessDeniedError,()=>Agent.builder().setModel("chat").build());
    "#,
    )
    .await
}

#[tokio::test]
async fn cancellation_distinguishes_waiting_from_running_tools() -> Result<()> {
    use http::{Router, Server, routing::post};
    use serde_json::{Value, json};
    let (tx, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let route = post(move |body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let messages = request["messages"].as_array().unwrap();
        let input = messages[1]["content"].as_str().unwrap();
        tx.send(input.to_owned()).unwrap();
        let choice = if messages.len() == 2 {
            json!({"finish_reason":"tool_calls","message":{"role":"assistant","content":null,
            "tool_calls":[{"id":"provider","type":"function","function":{
                "name":"stock","arguments":json!({"sku":input}).to_string()
            }}]}})
        } else {
            if input == "handler" {
                assert_eq!(messages[3]["tool_call_id"], "provider");
                assert_eq!(
                    serde_json::from_str::<Value>(messages[3]["content"].as_str().unwrap())
                        .unwrap(),
                    json!({"error":{"code":"TOOL_EXECUTION_FAILED"}})
                );
            }
            json!({"finish_reason":"stop","message":{"role":"assistant","content":"done"}})
        };
        json!({"choices":[choice]}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let source = publishing()
        .replace(
            "[agent.context]",
            "[[agent.access.agent]]\nid='a'\nactions=['emit']\n[agent.context]",
        )
        .replace(
            "https://example.invalid",
            &format!("http://{}", server.local_addr()),
        )
        .replace(
            "module=\"app\"\nhandler=\"unused\"",
            r#"module="inventory"
handler="checkStock"
max_concurrent=1
timeout='900ms'
context=["emit"]
hooks={after_tool=[{module="inventory",handler="audit",capabilities=["channel"]}]}"#,
        )
        + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n";
    let source = with_audit(source);
    let result=run_project(&source,r#"
        const audit=Channel.get("audit");
        const launch=(name,limits={})=>a.run(a.tasks.create(
            Task.builder().setMessage(name).setLimits(limits).build()));
        const events=(t,type)=>t.events.find({filter:e=>e.type===type});
        async function until(t,type) {
            for await(const e of t.events) if(e.type===type) return;
            throw Error("missing "+type+" in "+JSON.stringify(t.events.find()));
        }
        function interrupted(t,status) {
            const unknown=events(t,"toolResultUnknown");
            const call=events(t,"toolCall")[0].data;
            check(t.status===status && unknown.length===1 && unknown[0].data.callId===call.callId &&
                unknown[0].data.toolCallId==="provider" && !("arguments" in unknown[0].data) &&
                !events(t,"toolResult").length && !events(t,"final").length &&
                t.events.find().at(-1).data.status===status,"interrupted "+status);
        }
        await a.pause();
        const before=launch("before");
        await before.cancel();
        await a.resume();
        check(before.status==="canceled" && !events(before,"modelStart").length,"before dispatch");
        const active=launch("active");
        await until(active,"entered");
        const queued=launch("queued");
        await until(queued,"toolCall");
        await queued.cancel();
        check(queued.status==="canceled" && !events(queued,"entered").length &&
            !events(queued,"toolResultUnknown").length,"never dispatched");
        const waiting=launch("waiting",{timeoutMs:150});
        await waiting.wait();
        check(waiting.error.code==="TIME_LIMIT" && events(waiting,"toolCall").length===1 &&
            !events(waiting,"entered").length && !events(waiting,"toolResultUnknown").length,"queue deadline");
        const peer=launch("peer");
        await until(peer,"toolCall");
        try {await peer.wait({timeout:5});throw Error("expected wait timeout");}
        catch(e){if(e.code!=="TASK_WAIT_TIMEOUT") throw e;}
        await active.cancel();
        await active.cancel();
        await peer.wait();
        interrupted(active,"canceled");
        check(peer.status==="completed" && events(peer,"entered").length===1,"released slot");
        for (const [t,status] of [[queued,"canceled"],[waiting,"canceled"],[active,"unknown"]]) {
            const id=events(t,"toolCall")[0].data.callId;
            check((await audit.recv()).getField(id+"-"+status),"interrupted observer "+status);
        }
        const observing=launch("observing");
        await until(observing,"toolResult");
        const saved=events(observing,"toolResult")[0].data;
        check((await audit.recv()).getField(saved.callId+"-success"),"observer entered");
        await observing.cancel();
        check(observing.status==="canceled" && saved.result.count===37 &&
            events(observing,"toolResult").length===1 && !events(observing,"toolResultUnknown").length,
            "known outcome retained");
        const deadline=launch("deadline",{timeoutMs:300});
        await deadline.wait();
        interrupted(deadline,"failed");
        check(deadline.error.code==="TIME_LIMIT","task deadline");
        const limited=launch("limited",{maxEvents:11});
        await limited.wait();
        interrupted(limited,"failed");
        check(limited.error.code==="STORAGE_LIMIT" && limited.events.find().length===11,"reserved outcome");
        const failedCall=launch("handler");
        await failedCall.wait();
        check(failedCall.status==="completed" &&
            events(failedCall,"toolResult")[0].data.result.error.code==="TOOL_EXECUTION_FAILED" &&
            !events(failedCall,"toolResultUnknown").length &&
            !JSON.stringify(failedCall.events.find()).includes("private diagnostic"),"sanitized error");
        const invalid=launch("invalid");
        await invalid.wait();
        interrupted(invalid,"failed");
        check(invalid.error.code==="UNKNOWN_TOOL_RESULT","lost result");
        const timeout=launch("timeout");
        await timeout.wait();
        interrupted(timeout,"failed");
        check(timeout.error.code==="UNKNOWN_TOOL_RESULT" && a.stats.running===0 &&
            a.stats.queued===0,"tool deadline");
    "#,Some(r#"
        export async function audit(call) {
            if(!["queued","waiting","active","observing"].includes(call.arguments.sku)) return;
            const key=call.callId+"-"+call.outcome;
            await Channel.get("audit").send(Message.builder().setField(key,Bytes.copyFrom(new Uint8Array([1]))).build());
            if(call.arguments.sku==="observing") await new Promise(()=>{});
        }
        export async function checkStock({sku},context) {
            context.emit("entered",{sku});
            if(sku==="handler") throw Error("private diagnostic");
            if(sku==="invalid") return context;
            if(sku!=="peer" && sku!=="observing") await new Promise(()=>{});
            return {count:37};
        }
    "#)).await;
    server.stop().await?;
    result?;
    let mut inputs = Vec::new();
    while let Ok(name) = requests.try_recv() {
        inputs.push(name);
    }
    assert_eq!(
        inputs,
        [
            "active",
            "queued",
            "waiting",
            "peer",
            "peer",
            "observing",
            "deadline",
            "limited",
            "handler",
            "handler",
            "invalid",
            "timeout"
        ]
    );
    Ok(())
}

async fn stock_server() -> Result<http::Server> {
    use http::{Router, Server, routing::post};
    use serde_json::{Value, json};
    let route = post(|body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let messages = request["messages"].as_array().unwrap();
        let input = &messages[1]["content"];
        let choice = if messages.len() == 2 {
            let (name, args) = if input == "ask" {
                ("request_input", json!({"question":"Where?"}))
            } else if input == "protected" {
                ("stock", json!({"sku":"private-arg"}))
            } else {
                ("stock", json!({"sku":input}))
            };
            let mut calls = vec![json!({"id":"provider","type":"function","function":{
                "name":name,"arguments":args.to_string()
            }})];
            if input == "pair" {
                calls.push(json!({"id":"second","type":"function","function":{
                    "name":"stock","arguments":json!({"sku":"other"}).to_string()
                }}));
            }
            json!({"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":calls}})
        } else if input == "protected" && messages[3]["content"] == "private-result" {
            json!({"finish_reason":"stop","message":{"role":"assistant","content":"received"}})
        } else {
            json!({"finish_reason":"stop","message":{"role":"assistant","content":messages[3]["content"]}})
        };
        json!({"choices":[choice]}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    Ok(server)
}

fn delegation() -> String {
    publishing()
        .replace("\"manage\"", "\"manage\",\"fork\",\"delegate\"")
        .replace(
            "actions=[\"view\"]",
            "actions=[\"view\",\"run\",\"manage\"]",
        )
        .replace(
            "[agent.context]",
            r#"[[agent.agents]]
id="b"
[[agent.access.agent]]
id="b"
actions=["delegate"]
[agent.context]"#,
        )
        .replace(
            "[[module]]",
            "[agent.limits]\nmax_steps=2\nmax_queue_size=1\n[[module]]",
        )
}

fn delegated_input(server: &http::Server) -> String {
    delegation()
        .replace(
            "https://example.invalid",
            &format!("http://{}", server.local_addr()),
        )
        .replace("\"emit\",\"manage\"", "\"emit\",\"send\",\"manage\"")
        .replace("tools=[\"stock\"]", "tools=['request_input']")
        .replace("[agent.limits]", "tools=['request_input']\n[agent.limits]")
        .replace(
            "[[role.model]]",
            "[[role.tool]]\nid='request_input'\nactions=['view','call']\n[[role.model]]",
        )
}

async fn input_handler_server() -> Result<(http::Server, String)> {
    use http::{Router, Server, routing::post};
    use serde_json::{Value, json};
    let route = post(|body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let messages = request["messages"].as_array().unwrap();
        let input = messages[1]["content"].as_str().unwrap();
        let call = |id: &str, question: &str| {
            json!({"type":"function","id":id,"function":{
                "name":"request_input","arguments":json!({"question":question,"options":["A","B"]}).to_string()
            }})
        };
        let answer = |text: &str| json!({"finish_reason":"stop","message":{"role":"assistant","content":text}});
        let tools = |calls: Vec<Value>| {
            json!({"finish_reason":"tool_calls","message":{
                "role":"assistant","content":null,"tool_calls":calls
            }})
        };
        let choice = if messages[0]["content"] == "Dispatcher" {
            assert_eq!(messages.len(), 2);
            assert!(request.get("tools").is_none());
            assert_eq!(request["response_format"]["type"], "json_object");
            let payload: Value = serde_json::from_str(input).unwrap();
            assert_eq!(
                payload,
                json!({"question":payload["question"],"options":["A","B"]})
            );
            assert!(!input.contains("private"));
            match payload["question"].as_str().unwrap() {
                "cancel" => answer(r#"{"action":"cancel","reason":"private reason"}"#),
                "invalid" => answer("invalid"),
                "redirect" => answer(r#"{"action":"answer","message":"bad","taskId":"other"}"#),
                "recursive" => tools(vec![call("trap", "again")]),
                "next" => answer(r#"{"action":"answer","message":"B"}"#),
                _ => answer(r#"{"action":"answer","message":"A"}"#),
            }
        } else if messages.last().unwrap()["content"] == "private next" {
            assert_eq!(messages[0]["content"], "Worker");
            assert_eq!(messages[1]["content"], "private where");
            assert_eq!(messages[3]["role"], "assistant");
            assert_eq!(messages[3]["content"], "here");
            tools(vec![call("next", "next")])
        } else if messages.len() == 2 {
            let question = input.strip_prefix("private ").unwrap();
            let mut calls = vec![call("c1", question)];
            if question == "both" {
                calls.push(call("c2", "next"));
            }
            tools(calls)
        } else {
            assert_eq!(messages[3]["tool_call_id"], "c1");
            if input == "private both" {
                assert_eq!(messages[4]["tool_call_id"], "c2");
                answer(&format!(
                    "{}{}",
                    messages[3]["content"].as_str().unwrap(),
                    messages[4]["content"].as_str().unwrap()
                ))
            } else {
                answer(messages[3]["content"].as_str().unwrap())
            }
        };
        json!({"choices":[choice],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let source = delegated_input(&server)
        .replace(
            "instruction=\"Help\"\nroles",
            "instruction=\"Dispatcher\"\nroles",
        )
        .replace("max_queue_size=1", "max_queue_size=12")
        .replace(
            "[agent.context]",
            "[agent.input]\nhandler='b'\n[agent.context]",
        );
    Ok((server, source))
}

#[tokio::test]
async fn input_handler_answers_once_and_rejects_bad_decisions() -> Result<()> {
    let (server, source) = input_handler_server().await?;
    let result=run_with(&source,r#"
        const launch=key=>a.run(a.tasks.create(Task.builder().setMessage("private "+key).build()));
        const ok=launch("both"),cancel=launch("cancel");
        const invalid=["redirect","invalid","recursive"].map(launch);
        await a.drain();
        check(ok.status==="completed" && ok.result.message.content==="AB" &&
            ok.usage.tree.totalTokens===20 && ok.usage.totalTokens===10,"automatic answers and budget");
        const jobs=ok.subtasks.find();
        check(jobs.length===2 && jobs.every(t=>t.executorId==="b" && t.parentId===ok.id &&
            t.status==="completed" && t.usage.steps===1),"one job per question");
        check(ok.messages.find().map(m=>m.content).join()==="private both,A,B,AB","one copy");
        const code=t=>t.events.find().at(-1).data.code;
        check(cancel.status==="canceled" && code(cancel)==="INPUT_HANDLER_CANCELED" &&
            !JSON.stringify(cancel.events.find()).includes("private reason"),"cancel");
        for (const t of invalid) {
            check(t.status==="canceled" && code(t)==="INPUT_HANDLER_FAILED" &&
                t.subtasks.find().length===1 && t.subtasks.find()[0].subtasks.find().length===0 &&
                t.messages.find().length===1,"no recursive or invalid answers");
        }
    "#).await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn input_handler_obeys_manual_replies_deadlines_and_delegation_permissions() -> Result<()> {
    let (server, source) = input_handler_server().await?;
    let result=run_with(&source,r#"
        await b.pause();
        const launch=ms=>a.run(a.tasks.create(Task.builder().setMessage("private one")
            .setLimits({inputTimeoutMs:ms}).build()));
        const manual=launch(3000);
        await manual.wait();
        const q=manual.events.find().at(-1).data;
        const [job]=manual.subtasks.find();
        check(job?.status==="submitted","queued handler");
        await manual.send({message:"manual",callId:q.callId});
        check(job.status==="canceled","manual wins");
        const expired=launch(150);
        await a.drain();
        check(expired.status==="expired" && expired.subtasks.find()[0].status==="canceled","original expiry");
        await b.resume();
        check(manual.result.message.content==="manual" && b.stats.queued===0,"no late reply");
    "#).await;
    result?;
    let result = run_with(
        &source.replace("actions=[\"delegate\"]", "actions=[\"view\"]"),
        r#"
        const t=a.run(a.tasks.create(Task.builder().setMessage("private one").build()));
        await a.drain();
        check(t.status==="canceled" && t.events.find().at(-1).data.code==="INPUT_HANDLER_FAILED" &&
            t.subtasks.find().every(j=>!j.startedAt),"delegation denied");
    "#,
    )
    .await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn input_handler_uses_root_once_and_preserves_siblings() -> Result<()> {
    let (server, source) = input_handler_server().await?;
    let result=run_with(&source,r#"
        const root=a.tasks.create(Task.builder().setMessage("root").build());
        const child=a.fork();
        const launch=key=>root.subtasks.create(Task.builder().setMessage("private "+key).build()).delegate(child);
        await b.pause();
        const manual=launch("one");
        await manual.wait();
        const q=root.events.find().at(-1).data;
        const [pending]=root.subtasks.find({filter:t=>t.executorId==="b"});
        await root.send({message:"manual",callId:q.callId});
        check(pending.status==="canceled","manual answer closes forwarded job");
        await b.resume();
        await manual.wait();
        check(manual.result.message.content==="manual","reply reached source");
        const first=launch("cancel"),second=launch("one");
        await child.drain();
        const jobs=root.subtasks.find({filter:t=>t.executorId==="b"});
        check(root.status==="created" && jobs.length===3 && root.messages.find().length===1 &&
            first.status==="canceled" && second.result.message.content==="A","only original question canceled");
        check(first.subtasks.find().length===0 && second.subtasks.find().length===0,"only root dispatches");
        await child.dispose();
        await root.cancel();
    "#).await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn delegated_input_routes_nested_questions_and_restores_root() -> Result<()> {
    let server = stock_server().await?;
    let result = run_with(
        &delegated_input(&server),
        r#"
        const questions=t=>t.events.find({filter:e=>e.type==="inputRequired"}).map(e=>e.data);
        const ask=(limits={})=>Task.builder().setMessage("ask").setLimits(limits).build();
        const root=a.tasks.create(ask());
        const branch=root.subtasks.create(ask());
        const helper=a.fork();
        const first=branch.subtasks.create(ask()).delegate(helper);
        await root.wait({timeout:2000});
        const [q]=questions(root);
        check(root.status==="inputRequired" && !root.executorId && branch.status==="created" &&
            q.question==="Where?" && q.sourceTaskId===first.id && q.sourceAgentId===helper.id &&
            q.callId===questions(first)[0].callId && q.expiresAt===questions(first)[0].expiresAt &&
            !q.toolCallId && !q.requestId,"routed to root");
        const second=root.subtasks.create(ask()).delegate(b);
        await second.wait();
        check(questions(root).length===1 && second.status==="inputRequired","one at a time");
        async function invalid(t, callId) {
            try {await t.send({message:"stale",callId});throw Error("accepted wrong reply");}
            catch(e){if(e.code!=="TASK_INVALID_STATE")throw e;}
        }
        await invalid(first,q.callId);
        await invalid(root,questions(second)[0].callId);
        await root.send({message:"north",callId:q.callId});
        const next=questions(root).at(-1);
        check(root.status==="inputRequired" && next.sourceTaskId===second.id &&
            next.callId!==q.callId,"next question");
        await invalid(root,q.callId);
        await root.send({message:"south",callId:next.callId});
        await Promise.all([first.wait(),second.wait()]);
        check(first.result.message.content==="north" && second.result.message.content==="south" &&
            root.status==="created" && !root.startedAt && root.messages.find().length===1 &&
            !JSON.stringify(root.events.find()).includes("north"),"reply only at source");
        await invalid(root,next.callId);
        await helper.dispose();

        const canceled=branch.subtasks.create(ask()).delegate(b);
        await root.wait();
        await branch.cancel();
        check(canceled.status==="canceled" && root.status==="created","branch canceled");
        const limited=a.tasks.create(ask({maxEvents:16}));
        for(let i=0;i<9;i++)limited.emit("progress",{});
        const held=limited.subtasks.create(ask()).delegate(b);
        await limited.wait();
        check(limited.error?.code==="STORAGE_LIMIT" && held.status==="canceled","root storage limit");

        const expired=root.subtasks.create(ask({inputTimeoutMs:100})).delegate(b);
        await root.wait();
        const late=questions(root).at(-1);
        await b.drain();
        check(root.status==="created" && expired.status==="expired","original deadline");
        await invalid(root,late.callId);
        await root.cancel();
    "#,
    )
    .await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn delegated_input_shares_one_executor_slot_with_parent() -> Result<()> {
    let server = stock_server().await?;
    let source = delegated_input(&server).replace(
        "max_queue_size=1",
        "max_queue_size=2\nmax_concurrent_tasks=1",
    );
    let result=run_with(&source,r#"
        const ask=Task.builder().setMessage("ask").build();
        const root=a.tasks.create(ask);
        const child=root.subtasks.create(ask);
        const last=()=>root.events.find({filter:e=>e.type==="inputRequired"}).at(-1).data;
        await b.pause();
        root.delegate(b);
        child.delegate(b);
        await b.resume();
        await Promise.all([root.wait(),child.wait()]);
        check(!last().sourceTaskId && b.stats.waiting===2 && b.stats.available===1,"both questions");
        await b.pause();
        await root.send({message:"parent",callId:last().callId});
        check(last().sourceTaskId===child.id,"child question");
        await root.send({message:"child",callId:last().callId});
        await b.resume();
        await Promise.all([root.wait({timeout:2000}),child.wait({timeout:2000})]);
        check(child.result.message.content==="child" && root.result.message.content==="parent" &&
            b.stats.waiting===0 && b.stats.available===1,"no slot deadlock");
    "#).await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn delegated_input_waits_for_safe_point_without_repeating_generation() -> Result<()> {
    let server = stock_server().await?;
    let source=with_audit(delegated_input(&server)
        .replace("[[role.model]]", "[[role.channel]]\nid='gate'\nactions=['send','recv']\n[[role.model]]")
        .replace("[agent.context]", "[agent.hooks]\nafter_step=[{module='inventory',handler='hold',capabilities=['channel']}]\n[agent.context]")
        + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n"
        + "\n[[channel]]\nid='gate'\ncapacity=1\npublish=true\n");
    let result=run_project(&source,r#"
        const ask=Task.builder().setMessage("ask").build();
        const root=a.run(a.tasks.create(ask));
        const latest=()=>root.events.find({filter:e=>e.type==="inputRequired"}).at(-1).data;
        await root.wait();
        check(root.status==="inputRequired","unexpected initial state "+root.status+" "+root.error?.code);
        const own=latest();
        const first=root.subtasks.create(ask).delegate(b);
        await first.wait();
        check(latest().callId===own.callId && !own.sourceTaskId,"own question first");
        await root.send({message:"main",callId:own.callId});
        check(root.status==="inputRequired" && latest().sourceTaskId===first.id,"forward after local input");
        await root.send({message:"one",callId:latest().callId});
        await Channel.get("audit").recv();
        const second=root.subtasks.create(ask).delegate(b);
        await second.wait();
        check(root.status==="working","keep running step");
        await Channel.get("gate").send(Message.builder().build());
        await root.wait();
        check(root.status==="inputRequired" && latest().sourceTaskId===second.id &&
            a.stats.running===0 && a.stats.waiting===1,"suspended at boundary");
        await b.pause();
        await root.send({message:"two",callId:latest().callId});
        check(root.status==="working" && a.stats.running===0 && a.stats.waiting===1 &&
            second.status==="submitted","join without occupying a slot");
        await root.pause();
        check(root.status==="paused","pause during join");
        await root.resume();
        check(root.status==="working" && !root.result,"resume join");
        await b.resume();
        await Promise.all([root.wait(),first.wait(),second.wait()]);
        for(const t of [root,first,second])check(t.status==="completed",t.id+" "+t.status+" "+t.error?.code);
        check(root.result.message.content==="main" && root.usage.steps===2 &&
            root.messages.find().length===3 && root.events.find({filter:e=>e.type==="modelStart"}).length===2 &&
            first.result.message.content==="one" && second.result.message.content==="two","one completion");
    "#,Some(r#"
        export async function hold(c) {
            if(c.result?.final) {
                await Channel.get("audit").send(Message.builder().build());
                await Channel.get("gate").recv();
            }
        }
    "#)).await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn delegate_checks_authority_context_and_ownership() -> Result<()> {
    for source in [
        delegation().replace("[[agent.agents]]\nid=\"b\"", ""),
        delegation().replace("actions=[\"delegate\"]", "actions=[\"view\"]"),
        delegation().replace(",\"delegate\"", ""),
        delegation().replace(
            "actions=[\"view\",\"run\",\"manage\"]",
            "actions=[\"view\"]",
        ),
    ] {
        run_with(
            &source,
            r#"
            const t=a.tasks.create(Task.builder().setMessage("hi").build());
            expect(AccessDeniedError,()=>t.delegate(b));
            check(t.status==="created" && !t.executorId,"atomic refusal");
        "#,
        )
        .await?;
    }
    run_with(&delegation(),r#"
        const request=Task.builder().setMessage("hi").build();
        const ctx=a.contexts.create(Context.builder().setConcurrency("reject").build());
        const t=ctx.tasks.create(request);
        const saved=a.tasks.get(t.id);
        const copy=Agent.builder().from(a).build();
        const unrelated=copy.fork();
        expect(TypeError,()=>t.delegate("b"));
        for(const target of [a,copy,unrelated])expect(AccessDeniedError,()=>t.delegate(target));
        await b.pause();
        check(t.delegate(b)===t && saved.ownerId==="a" && saved.contextId===ctx.id &&
            saved.executorId==="b" && saved.status==="submitted" && saved.limits.maxSteps===2,"identity");
        check(b.stats.queued===1 && !a.stats.queued && b.tasks.find().length===0,"executor queue");
        for(const start of [()=>t.delegate(b),()=>a.run(saved)]) {
            try {start();throw Error("submitted twice");}
            catch(e){if(e.code!=="TASK_INVALID_STATE")throw e;}
        }
        check(a.run(ctx.tasks.create(request)).error.code==="CONTEXT_BUSY","shared context");
        check(a.tasks.create(request).delegate(b).error.code==="QUEUE_FULL","executor capacity");
        await t.cancel();
        const child=a.fork();
        await child.pause();
        const root=a.tasks.create(request);
        const sub=root.subtasks.create(request).delegate(child);
        check(sub.parent.id===root.id && sub.executorId===child.id && root.subtasks.get(sub.id).ownerId==="a","tree");
        try {await child.dispose();throw Error("released busy child");}
        catch(e){if(e.code!=="AGENT_BUSY")throw e;}
        await root.cancel();
        check(sub.status==="canceled","cancel tree");
        await child.dispose();
        await unrelated.dispose();
        await copy.dispose();
    "#).await
}

#[tokio::test]
async fn delegate_hooks_run_once_before_target_and_keep_history_private() -> Result<()> {
    use http::{Router, Server, routing::post};
    use serde_json::{Value, json};
    let route = post(|body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let messages = &request["messages"];
        let reply = if messages[0]["content"] == "Worker" {
            assert_eq!(messages.as_array().unwrap().len(), 2);
            assert_eq!(messages[1]["content"], "public");
            assert!(request.get("tools").is_none());
            "worker result"
        } else {
            assert_eq!(messages[1]["content"], "private");
            "owner result"
        };
        json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":reply}}],
            "usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}})
        .to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let source=with_audit(delegation()
        .replace("https://example.invalid",&format!("http://{}",server.local_addr()))
        .replace("[agent.context]",r#"[agent.hooks]
before_delegate=[{module="inventory",handler="check",capabilities=["channel"]}]
after_delegate=[{module="inventory",handler="report",capabilities=["channel"]}]
[agent.context]"#)
        .replace("instruction=\"Help\"\nroles", "instruction=\"Worker\"\nroles")
        .replace("[agent.limits]", "[agent.hooks]\nbefore_run=[{module='inventory',handler='run',capabilities=['channel']}]\n[agent.limits]")
        + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n");
    let result=run_project(&source,r#"
        const audit=Channel.get("audit");
        const ctx=a.contexts.create(Context.builder().setConcurrency("sequential").build());
        const make=text=>ctx.tasks.create(Task.builder().setMessage(text).build());
        const first=make("private"),second=make("public");
        await a.pause();
        a.run(first);
        second.delegate(b);
        await second.pause();
        await second.resume();
        check(!audit.tryRecv(),"context order");
        await a.resume();
        await second.wait();
        check(first.status==="completed" && second.result.message.content==="worker result","target");
        for(const key of ["beforeDelegate","success","beforeRun"])
            check(audit.tryRecv()?.getField(second.id+"-"+key),key);
        const child=a.fork();
        const denied=make("private").delegate(child);
        await denied.wait();
        check(denied.status==="failed" && denied.error.code==="DELEGATE_ACCESS_DENIED" &&
            !denied.events.find().some(e=>e.type==="modelStart") &&
            !JSON.stringify(denied.error).includes("private"),"denied before generation");
        for(const key of ["beforeDelegate","denied"])check(audit.tryRecv()?.getField(denied.id+"-"+key),key);
        check(!audit.tryRecv(),"extra hook");
        await child.dispose();
        const root=make("private");
        const budget=root.remaining.tokens;
        const sub=root.subtasks.create(Task.builder().setMessage("public").build()).delegate(b);
        await sub.wait();
        check(sub.status==="completed" && root.usage.tree.totalTokens===5 &&
            root.remaining.tokens===budget-5,"delegated tree usage");
        await root.cancel();
    "#,Some(r#"
        async function mark(c,key) {
            if(!Object.isFrozen(c) || c.subject!==Access.current().executor.id ||
                c.subject!=="agent:"+c.agent.id || /private|public/.test(JSON.stringify(c)))throw Error("scope");
            await Channel.get("audit").send(Message.builder().setField(c.task.id+"-"+key,
                Bytes.copyFrom(new Uint8Array([1]))).build());
        }
        export async function check(c) {
            if(c.agent.id!=="a" || !Object.isFrozen(c.target))throw Error("owner");
            await mark(c,c.name);
            return c.target.id==="b"?c.allow():c.deny("private");
        }
        export async function report(c) {
            if(c.deny || (c.started?c.result.executorId!==c.target.id:c.error.code!=="DELEGATE_ACCESS_DENIED"))
                throw Error("report");
            await mark(c,c.outcome);
        }
        export async function run(c) {
            if(c.agent.id!=="b" || Access.current().caller.id!=="agent:a")throw Error("executor");
            await mark(c,c.name);
        }
    "#)).await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn delegate_runs_tools_with_executor_identity_and_tighter_limits() -> Result<()> {
    let server = stock_server().await?;
    let source = delegation()
        .replace(
            "https://example.invalid",
            &format!("http://{}", server.local_addr()),
        )
        .replace(
            "module=\"app\"\nhandler=\"unused\"",
            "module='inventory'\nhandler='stock'\ncontext=['agent_id','task_id']",
        )
        .replace("[agent.limits]", "tools=['stock']\n[agent.limits]")
        + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n";
    let result=run_project(&source,r#"
        const root=a.tasks.create(Task.builder().setMessage("root").build());
        const sub=root.subtasks.create(Task.builder().setMessage("query").build()).delegate(b);
        await sub.wait();
        check(sub.status==="completed" && sub.result.message.content===sub.id &&
            sub.usage.toolCalls===1 && sub.usage.steps===2 &&
            sub.events.find().some(e=>e.type==="toolResult" && e.agentId==="b"),"delegated tool");
        const limited=root.subtasks.create(Task.builder().setMessage("query").setLimits({maxSteps:1}).build());
        limited.delegate(b);
        await limited.wait();
        check(limited.error.code==="STEP_LIMIT" && limited.limits.maxSteps===1,"stricter task limit");
        await root.cancel();
    "#,Some(r#"
        export function stock({sku},ctx) {
            const access=Access.current();
            if(sku!=="query" || ctx.agentId!=="b" || access.caller.id!=="agent:a" ||
               access.executor.id!=="agent:b")throw Error("wrong executor");
            return ctx.taskId;
        }
    "#)).await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn fork_hooks_gate_visibility_startup_and_capacity() -> Result<()> {
    let server = stream_server().await?;
    let source = with_audit(
        publishing()
            .replace("\"manage\"", "\"manage\",\"fork\",\"delegate\"")
            .replace(
                "https://example.invalid",
                &format!("http://{}", server.local_addr()),
            )
            .replace("[[model]]", "[[model]]\nstream=true")
            .replace(
                "[[role.model]]",
                "[[role.channel]]\nid='gate'\nactions=['send','recv']\n[[role.model]]",
            )
            .replace(
                "[agent.context]",
                r#"[agent.hooks]
before_fork=[{module="inventory",handler="check",capabilities=["channel"]}]
after_fork=[{module="inventory",handler="observe",capabilities=["channel"]}]
before_start=[{module="inventory",handler="start",capabilities=["channel"]}]
[agent.context]"#,
            )
            + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n"
            + "\n[[channel]]\nid='gate'\ncapacity=1\npublish=true\n"
            + "\n[runtime]\nmax_temporary_agents=1\n",
    );
    let result=run_project(&source,r#"
        const audit=Channel.get("audit");
        const request=Task.builder().setMessage("hi").build();
        async function expectMark(agent,key) {
            check((await audit.recv()).getField(agent.id+"-"+key),key);
        }
        const child=a.fork({instruction:"private"});
        const task=child.run(child.tasks.create(request));
        await expectMark(child,"beforeFork");
        check(!a.children.find().length && task.status==="submitted" && !task.startedAt,"pending");
        for (const copy of [()=>child.fork(),()=>a.fork(child),()=>Agent.builder().from(child).build()]) {
            try {copy();throw Error("copied pending child");}
            catch(e){if(e.code!=="AGENT_NOT_READY")throw e;}
        }
        await Channel.get("gate").send(Message.builder().build());
        await expectMark(child,"success");
        await expectMark(child,"beforeStart");
        await task.wait();
        check(task.status==="completed" && a.children.get(child.id).parent===a,"admitted");
        await child.dispose();

        const denied=a.fork(b);
        const jobs=[denied.run(denied.tasks.create(request)),denied.tasks.create(request),
            denied.run(denied.tasks.create(request)),a.tasks.create(request).delegate(denied)];
        await expectMark(denied,"beforeFork");
        await jobs[2].pause();
        await Channel.get("gate").send(Message.builder().build());
        await expectMark(denied,"denied");
        for(const t of jobs) {
            check(t.status==="rejected" && !t.startedAt && t.error.code==="FORK_ACCESS_DENIED" &&
                !t.events.find().some(e=>e.type==="modelStart") &&
                !JSON.stringify(t.events.find()).includes("private"),"rejected");
        }
        check(!a.children.find().length,"rollback");
        try {denied.tasks.create(request);throw Error("still live");}
        catch(e){if(e.code!=="AGENT_DISPOSED")throw e;}
        const copy=Agent.builder().from(a).build();
        await expectMark(copy,"beforeStart");
        await copy.dispose();
        const pending=a.fork();
        await expectMark(pending,"beforeFork");
        await pending.dispose();
        await expectMark(pending,"canceled");
        check(!audit.tryRecv(),"extra lifecycle event");
    "#,Some(r#"
        async function mark(id,key) {
            await Channel.get("audit").send(Message.builder().setField(id+"-"+key,
                Bytes.copyFrom(new Uint8Array([1]))).build());
        }
        export async function start(c) {
            if(c.agent.temporary)await mark(c.agent.id,c.name);
        }
        async function record(c,key) {
            if(c.subject!==Access.current().executor.id || c.subject!=="agent:a" || c.agent.id!=="a" ||
                c.executionId!=="fork:"+c.child.id || c.model.id!=="chat" || !Object.isFrozen(c.child) ||
                !Object.isFrozen(c) || /private|Help/.test(JSON.stringify(c)))throw Error("snapshot");
            await mark(c.child.id,key);
        }
        export async function check(c) {
            await record(c,c.name);
            await Channel.get("gate").recv();
            if(c.toolCount===0)return c.deny("private");
            return c.allow();
        }
        export async function observe(c) {
            if(c.allow || c.deny || c.phase!=="after" || c.name!=="afterFork" ||
                (c.started ? c.result.id!==c.child.id :
                    c.error.code!==(c.outcome==="denied"?"FORK_ACCESS_DENIED":"FORK_CANCELLED")))throw Error("outcome");
            await record(c,c.outcome);
            throw Error("ignored observer error");
        }
    "#)).await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn agent_lifecycle_hooks_gate_shared_startup_and_observe_disposal() -> Result<()> {
    let server = stream_server().await?;
    let source = with_audit(
        publishing()
            .replace("\"manage\"", "\"manage\",\"fork\"")
            .replace(
                "https://example.invalid",
                &format!("http://{}", server.local_addr()),
            )
            .replace("[[model]]", "[[model]]\nstream=true")
            .replace(
                "[[role.model]]",
                "[[role.channel]]\nid='gate'\nactions=['send','recv']\n[[role.model]]",
            )
            .replace(
                "[agent.context]",
                r#"[agent.hooks]
before_start=[{module="inventory",handler="check",capabilities=["channel"]}]
after_ready=[{module="inventory",handler="ready",capabilities=["channel"]}]
before_dispose=[{module="inventory",handler="release",capabilities=["channel"]}]
after_dispose=[{module="inventory",handler="release",capabilities=["channel"]}]
[agent.context]"#,
            )
            + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n"
            + "\n[[channel]]\nid='gate'\ncapacity=1\npublish=true\n",
    );
    let result=run_project(&source,r#"
        const trace=Channel.get("audit");
        async function expectMark(agent,key) {
            check((await trace.recv()).getField(agent.id+"-"+key),key);
        }
        check(trace.tryRecv()?.getField("a-beforeStart") && trace.tryRecv()?.getField("a-afterReady"),"configured");
        const submit=agent=>agent.run(agent.tasks.create(Task.builder().setMessage("hi").build()));
        const child=a.fork();
        const t=submit(child),other=submit(child);
        await expectMark(child,"beforeStart");
        check([t,other].every(x=>x.status==="submitted" && !x.startedAt),"both waiting");
        try {await child.dispose();throw Error("released busy agent");}
        catch(e){if(e.code!=="AGENT_BUSY")throw e;}
        await Channel.get("gate").send(Message.builder().build());
        await expectMark(child,"afterReady");
        await Promise.all([t.wait(),other.wait()]);
        check(t.status==="completed" && other.status==="completed","ready once");
        await child.dispose();
        await child.dispose();
        await expectMark(child,"beforeDispose-dispose-true");
        await expectMark(child,"afterDispose-dispose-true");

        const denied=Agent.builder().from(a).setId("denied").build();
        const deniedTasks=[submit(denied),submit(denied)];
        await Promise.all(deniedTasks.map(t=>t.wait()));
        await expectMark(denied,"beforeStart");
        for(const t of deniedTasks) {
            check(t.status==="rejected" && t.error.code==="AGENT_START_DENIED" && !t.startedAt &&
                !t.events.find().some(e=>e.type==="modelStart") &&
                !JSON.stringify(t.events.find()).includes("private"),"denied before generation");
        }
        await denied.dispose();
        await expectMark(denied,"beforeDispose-dispose-false");
        await expectMark(denied,"afterDispose-dispose-false");

        const pending=a.fork();
        await expectMark(pending,"beforeStart");
        await pending.dispose();
        await expectMark(pending,"beforeDispose-dispose-false");
        await expectMark(pending,"afterDispose-dispose-false");
        check(!trace.tryRecv(),"extra lifecycle event");
    "#,Some(r#"
        async function mark(c,key) {
            if(c.subject!==Access.current().executor.id || c.subject!=="agent:"+c.agent.id ||
                c.executionId!==c.subject || c.model.id!=="chat" || !Object.isFrozen(c) ||
                !Object.isFrozen(c.agent) || JSON.stringify(c).includes("Help")) throw Error("snapshot");
            await Channel.get("audit").send(Message.builder().setField(c.agent.id+"-"+key,
                Bytes.copyFrom(new Uint8Array([1]))).build());
        }
        export async function check(c) {
            if(c.phase!=="before" || c.requestApproval || c.respond) throw Error("decision");
            await mark(c,c.name);
            if(c.agent.id==="denied")return c.deny("private reason");
            if(c.agent.temporary) {
                if(c.agent.parentId!=="a")throw Error("parent");
                await Channel.get("gate").recv();
            }
            return c.allow();
        }
        export async function ready(c) {
            await mark(c,c.name);
            throw Error("ignored ready failure");
        }
        export async function release(c) {
            if(c.deny || c.allow || c.phase!==(c.name==="beforeDispose"?"before":"after"))
                throw Error("disposal should only notify");
            await mark(c,[c.name,c.reason,c.ready].join("-"));
            if(c.phase==="before")throw Error("cleanup must continue");
        }
    "#)).await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn agent_lifecycle_hooks_cover_startup_denial_instance_exit_and_shutdown() -> Result<()> {
    let source = publishing()
        .replace("\"manage\"", "\"manage\",\"fork\"")
        .replace(
            "[[role.model]]",
            "[[role.volume]]\nid='signal'\nactions=['write']\n[[role.model]]",
        )
        .replace(
            "[agent.context]",
            r#"[agent.hooks]
before_start=[{module="inventory",handler="check"}]
after_dispose=[{module="inventory",handler="release",capabilities=["volume"]}]
[agent.context]"#,
        )
        + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n";
    let denied = run_project(
        &source,
        "throw Error('must not start')",
        Some(
            r#"
        export function check(c){return c.deny("private reason");}
        export function release(){}
    "#,
        ),
    )
    .await
    .unwrap_err();
    assert!(
        denied.to_string().contains("AGENT_START_DENIED")
            && !denied.to_string().contains("private")
    );
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("main.js"),
        r#"
        Agent.builder().from(Agent.get("a")).setId("copy").build();
    "#,
    )?;
    std::fs::write(
        dir.path().join("inventory.js"),
        r#"
        export function check(){}
        export async function release(c) {
            await Volume.get("signal").get(c.agent.id+"-"+c.reason).write(new Uint8Array([1]));
        }
    "#,
    )?;
    let config = toml::from_str::<ConfigFile>(&source)?.resolve(dir.path())?;
    let (tx, stop) = watch::channel(false);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let run=Builder::new(config).run(stop);
        tokio::pin!(run);
        tokio::select! {
            result=&mut run => {result?;anyhow::bail!("unexpected exit")},
            ()=async {while !dir.path().join("copy-instanceExit").exists(){tokio::task::yield_now().await;}}=>{}
        }
        tx.send_replace(true);
        run.await.map_err(anyhow::Error::from)
    }).await??;
    assert_eq!(std::fs::read(dir.path().join("a-shutdown"))?, [1]);
    Ok(())
}

#[tokio::test]
async fn transition_hooks_track_committed_events_and_cascaded_cancel() -> Result<()> {
    let source = with_audit(
        publishing().replace(
            "[agent.context]",
            r#"[agent.hooks]
on_pause=[{module="inventory",handler="agent",capabilities=["channel"]}]
on_resume=[{module="inventory",handler="agent",capabilities=["channel"]}]
on_cancel=[{module="inventory",handler="agent",capabilities=["channel"]}]
[agent.task_hooks]
on_pause=[{module="inventory",handler="selected",capabilities=["channel"]}]
on_resume=[{module="inventory",handler="selected",capabilities=["channel"]}]
on_cancel=[{module="inventory",handler="selected",capabilities=["channel"],background=true}]
[agent.context]"#,
        ) + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n",
    );
    run_project(&source,r#"
        const trace=Channel.get("audit");
        const selected={module:"inventory",handler:"selected"};
        const builder=Task.builder().setMessage("private text")
            .onPause(selected).onResume(selected).onCancel(selected);
        expect(TypeError,()=>builder.onResume(selected));
        expect(AccessDeniedError,()=>a.tasks.create(Task.builder().setMessage("x")
            .onCancel({module:"inventory",handler:"agent"}).build()));
        check(!a.tasks.find().length,"no partial writes");
        await a.pause();
        const parent=a.tasks.create(builder.build());
        const child=a.run(parent.subtasks.create(builder.build()));
        await child.pause();
        try {await child.pause();throw Error("accepted second pause");}
        catch(e){if(e.code!=="TASK_INVALID_STATE")throw e;}
        await child.resume();
        await child.pause();
        await parent.cancel();
        await parent.cancel();
        await child.cancel();
        await a.resume();
        check(!child.startedAt && child.status==="canceled","canceled before running");
        async function verify(t,event,name,from) {
            check(event.type==="status" && event.taskId===t.id,"status event");
            const key=[event.id,event.timestamp,name,from,event.data.status].join("-");
            for(const level of ["selected","agent"])
                check((await trace.recv()).getField(level+"-"+key),level+" "+key);
        }
        const events=child.events.find({filter:e=>e.type==="status"});
        check(events.length===6,"no duplicate transitions");
        await verify(child,events[2],"onPause","submitted");
        await verify(child,events[3],"onResume","paused");
        await verify(child,events[4],"onPause","submitted");
        await verify(parent,parent.events.find().at(-1),"onCancel","created");
        await verify(child,events[5],"onCancel","paused");
        check(!trace.tryRecv(),"one notification per binding");
    "#,Some(r#"
        async function mark(c,level) {
            if(c.id!==c.eventId+":"+c.name || c.phase!=="after" || c.subject!==Access.current().executor.id ||
               c.task.id!==c.executionId || c.agent.id!=="a" || c.model.id!=="chat" || c.usage.steps!==0 ||
               c.allow || c.deny || typeof Volume!=="undefined" || !Object.isFrozen(c) ||
               !Object.isFrozen(c.usage.tree) || JSON.stringify(c).includes("private")) throw Error("snapshot");
            const key=[level,c.eventId,c.timestamp,c.name,c.previousStatus,c.status].join("-");
            await Channel.get("audit").send(Message.builder().setField(key,Bytes.copyFrom(new Uint8Array([1]))).build());
        }
        export async function selected(c) {await mark(c,"selected"); throw Error("observer failure");}
        export function agent(c) {return mark(c,"agent");}
    "#)).await
}

#[tokio::test]
async fn run_hooks_follow_the_task_across_pauses_and_terminal_states() -> Result<()> {
    let server = stock_server().await?;
    let source = with_audit(
        publishing()
            .replace("\"manage\"", "\"manage\",\"approve\",\"send\"")
            .replace(
                "https://example.invalid",
                &format!("http://{}", server.local_addr()),
            )
            .replace(
                "[[role.model]]",
                r#"[[role.channel]]
id="gate"
actions=["send","recv"]
[[role.tool]]
id="request_input"
actions=["view","call"]
[[role.model]]"#,
            )
            .replace("tools=[\"stock\"]", "tools=['stock','request_input']")
            .replace(
                "[agent.context]",
                r#"[agent.hooks]
before_run=[{module="inventory",handler="start",capabilities=["channel"]}]
after_run=[{module="inventory",handler="finish",capabilities=["channel"]}]
[agent.task_hooks]
before_run=[{module="inventory",handler="gate",capabilities=["channel"]},
            {module="inventory",handler="deny"}]
after_run=[{module="inventory",handler="audit",capabilities=["channel"]}]
on_pause=[{module="inventory",handler="state",capabilities=["channel"]}]
on_resume=[{module="inventory",handler="state",capabilities=["channel"]}]
on_cancel=[{module="inventory",handler="state",capabilities=["channel"]}]
[agent.context]"#,
            )
            + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n"
            + "\n[[channel]]\nid='gate'\ncapacity=1\npublish=true\n",
    );
    let result=run_project(&source,r#"
        const trace=Channel.get("audit");
        async function expectMark(t,key) {
            check((await trace.recv()).getField(t.id+"-"+key),key);
        }
        const launch=builder=>a.run(a.tasks.create(builder.setMessage("ask").build()));
        const gate={module:"inventory",handler:"gate"};
        const audit={module:"inventory",handler:"audit"};
        expect(AccessDeniedError,()=>launch(Task.builder().onAfterRun(gate)));
        expect(AccessDeniedError,()=>launch(Task.builder().onBeforeStep(gate)));
        check(!a.tasks.find().length,"atomic selection");
        const selected=Task.builder().onBeforeRun(gate).onAfterRun(audit).setApproval("always");
        expect(TypeError,()=>selected.onBeforeRun(gate));
        await a.pause();
        const never=launch(selected);
        await never.cancel();
        await a.resume();
        check(!never.startedAt && !trace.tryRecv(),"not admitted");

        const state={module:"inventory",handler:"state"};
        const t=launch(selected.onPause(state).onResume(state));
        await expectMark(t,"start");
        await expectMark(t,"gate");
        await Promise.all([t.pause(),Channel.get("gate").send(Message.builder().build())]);
        await expectMark(t,"onPause-working-paused");
        check(t.status==="paused" && !t.usage.steps && !trace.tryRecv(),"pause before first step");
        await t.resume();
        await expectMark(t,"onResume-paused-submitted");
        await t.wait();
        check(t.status==="approvalRequired" && !trace.tryRecv(),"approval is not terminal");
        await t.approvals.find()[0].approve();
        await t.wait();
        check(t.status==="inputRequired" && !trace.tryRecv(),"input is not terminal");
        await t.send({message:"private answer"});
        await t.wait();
        await expectMark(t,"audit");
        await expectMark(t,"completed-success-true-2-1");
        check(t.status==="completed" && t.result.message.content==="private answer" && !trace.tryRecv(),"once");

        const denied=launch(Task.builder().onBeforeRun({module:"inventory",handler:"deny"}));
        await denied.wait();
        await expectMark(denied,"start");
        await expectMark(denied,"failed-denied-false-0-0-RUN_ACCESS_DENIED");
        check(denied.error instanceof AgentError && denied.error.code==="RUN_ACCESS_DENIED" &&
            !JSON.stringify(denied.events.find()).includes("private") &&
            !denied.events.find().some(e=>e.type==="modelStart"),"before generation");

        const canceled=launch(selected.onCancel(state));
        await expectMark(canceled,"start");
        await expectMark(canceled,"gate");
        await canceled.cancel();
        await expectMark(canceled,"onCancel-working-canceled");
        await expectMark(canceled,"audit");
        await expectMark(canceled,"canceled-canceled-false-0-0-RUN_CANCELLED");

        const waiting=launch(Task.builder().onCancel(state));
        await waiting.wait();
        await expectMark(waiting,"start");
        await waiting.cancel();
        await waiting.cancel();
        await expectMark(waiting,"onCancel-inputRequired-canceled");
        await expectMark(waiting,"canceled-canceled-true-1-1-RUN_CANCELLED");
        const limited=launch(Task.builder().setLimits({maxToolCalls:0}));
        await limited.wait();
        await expectMark(limited,"start");
        await expectMark(limited,"failed-error-true-1-0-TOOL_CALL_LIMIT");

        const expired=launch(Task.builder().setLimits({inputTimeoutMs:50}));
        await a.drain();
        await expectMark(expired,"start");
        await expectMark(expired,"expired-error-true-1-1-TASK_EXPIRED");
        check(!trace.tryRecv(),"extra run hook");
    "#,Some(r#"
        async function mark(c,key) {
            await Channel.get("audit").send(Message.builder().setField(c.task.id+"-"+key,
                Bytes.copyFrom(new Uint8Array([1]))).build());
        }
        export function state(c) {return mark(c,[c.name,c.previousStatus,c.status].join("-"));}
        export function start(c) {
            if(c.name!=="beforeRun" || c.respond || c.requestApproval || c.step || c.requestId ||
                c.task.id!==c.executionId || c.subject!==Access.current().executor.id ||
                c.agent.id!=="a" || c.model.id!=="chat" || !Object.isFrozen(c.task)) throw Error("snapshot");
            return mark(c,"start");
        }
        export async function gate(c) {
            await mark(c,"gate");
            await Channel.get("gate").recv();
            return c.allow();
        }
        export function deny(c) {return c.deny("private reason");}
        export async function audit(c) {
            await mark(c,"audit");
            throw Error("observer failure");
        }
        export function finish(c) {
            if(c.name!=="afterRun" || c.result || !Object.isFrozen(c.usage.tree) ||
                !Object.isFrozen(c) || /private|Where/.test(JSON.stringify(c))) throw Error("snapshot");
            const keys=[c.status,c.outcome,c.started,c.usage.steps,c.usage.toolCalls];
            if(c.error)keys.push(c.error.code);
            return mark(c,keys.join("-"));
        }
    "#)).await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn step_hooks_span_approval_and_input_and_close_once() -> Result<()> {
    let server = stock_server().await?;
    let source = with_audit(
        publishing()
            .replace("\"manage\"", "\"manage\",\"approve\",\"send\"")
            .replace(
                "https://example.invalid",
                &format!("http://{}", server.local_addr()),
            )
            .replace(
                "[[role.model]]",
                "[[role.tool]]\nid='request_input'\nactions=['view','call']\n[[role.model]]",
            )
            .replace("tools=[\"stock\"]", "tools=['stock','request_input']")
            .replace(
                "[agent.context]",
                r#"[agent.hooks]
before_step=[{module="inventory",handler="check",capabilities=["channel"]}]
after_step=[{module="inventory",handler="observe",capabilities=["channel"]}]
before_model=[{module="inventory",handler="model",capabilities=["channel"]}]
after_model=[{module="inventory",handler="model",capabilities=["channel"]}]
after_tool=[{module="inventory",handler="tool",capabilities=["channel"]}]
[agent.task_hooks]
before_step=[{module="inventory",handler="guard",capabilities=["channel"]},
             {module="inventory",handler="deny"}]
after_step=[{module="inventory",handler="audit",capabilities=["channel"]}]
[agent.context]"#,
            )
            + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n",
    );
    let result=run_project(&source,r#"
        const trace=Channel.get("audit");
        function order(keys) {
            for(const key of keys.split(" ")) check(trace.tryRecv()?.getField(key),"expected "+key);
            check(!trace.tryRecv(),"extra hook");
        }
        const launch=builder=>a.run(a.tasks.create(builder.setMessage("ask").build()));
        const guard={module:"inventory",handler:"guard"};
        const audit={module:"inventory",handler:"audit"};
        expect(AccessDeniedError,()=>launch(Task.builder().onAfterStep(guard)));
        expect(AccessDeniedError,()=>launch(Task.builder().onBeforeModel(guard)));
        check(!a.tasks.find().length,"atomic selection");
        const selected=Task.builder().onBeforeStep(guard).onAfterStep(audit)
            .setApproval("always").setLimits({maxSteps:2,maxToolCalls:1});
        expect(TypeError,()=>selected.onAfterStep(audit));
        const t=launch(selected);
        await t.wait();
        check(t.status==="approvalRequired","waiting approval");
        order("before1 guard1 beforeModel1 afterModel1");
        await t.approvals.find()[0].approve();
        await t.wait();
        check(t.status==="inputRequired" && !trace.tryRecv(),"still inside first step");
        await t.send({message:"private answer"});
        await t.wait();
        check(t.status==="completed" && t.usage.steps===2 && t.usage.toolCalls===1,"budget");
        order("tool-success audit1 after1-false before2 guard2 beforeModel2 afterModel2 audit2 after2-true");

        const denied=launch(Task.builder().onBeforeStep({module:"inventory",handler:"deny"}));
        await denied.wait();
        check(denied.error instanceof AgentError && denied.error.code==="STEP_ACCESS_DENIED" &&
            !JSON.stringify(denied.events.find()).includes("private") &&
            !denied.events.find().some(e=>e.type==="modelStart"),"denied before generation");
        order("before1 denied-false-STEP_ACCESS_DENIED");

        const limited=launch(Task.builder().setLimits({maxToolCalls:0}));
        await limited.wait();
        check(limited.error.code==="TOOL_CALL_LIMIT","limit");
        for(const key of ["before1","beforeModel1","afterModel1","error-true-TOOL_CALL_LIMIT"])
            check((await trace.recv()).getField(key),key);
        const canceled=launch(Task.builder().setApproval("always"));
        await canceled.wait();
        order("before1 beforeModel1 afterModel1");
        await canceled.cancel();
        check((await trace.recv()).getField("tool-canceled") &&
            (await trace.recv()).getField("canceled-true-STEP_CANCELLED"),"waiting cancellation");

        const expired=launch(Task.builder().setLimits({inputTimeoutMs:50}));
        await a.drain();
        check(expired.status==="expired","input expired");
        for(const key of ["before1","beforeModel1","afterModel1","tool-canceled","error-true-TASK_EXPIRED"])
            check((await trace.recv()).getField(key),key);
        check(!trace.tryRecv(),"expired once");
    "#,Some(r#"
        async function mark(key) {
            await Channel.get("audit").send(Message.builder().setField(key,Bytes.copyFrom(new Uint8Array([1]))).build());
        }
        export function check(c) {
            if(c.name!=="beforeStep" || c.respond || c.requestApproval || c.step<1 ||
               c.requestId!==c.task.id+"-r"+c.step || !Object.isFrozen(c) ||
               c.agent.id!=="a" || c.model.id!=="chat" || c.subject!==Access.current().executor.id)
                throw Error("snapshot");
            return mark("before"+c.step);
        }
        export function guard(c) {return mark("guard"+c.step);}
        export function deny(c) {return c.deny("private reason");}
        export function model(c) {return mark(c.name+c.step);}
        export function tool(c) {return mark("tool-"+c.outcome);}
        export async function audit(c) {
            await mark("audit"+c.step);
            throw Error("observer failure");
        }
        export function observe(c) {
            if(c.name!=="afterStep" || !Object.isFrozen(c) || /private|Where/.test(JSON.stringify(c)))
                throw Error("snapshot");
            if(c.outcome==="success" && c.started && Object.isFrozen(c.result))
                return mark("after"+c.step+"-"+c.result.final);
            return mark(c.outcome+"-"+c.started+"-"+c.error.code);
        }
    "#)).await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn task_hooks_are_scoped_ordered_and_inherited() -> Result<()> {
    let server = stock_server().await?;
    let source=with_audit(publishing()
        .replace("actions=[\"view\"]","actions=['view','run']")
        .replace("https://example.invalid",&format!("http://{}",server.local_addr()))
        .replace("module=\"app\"\nhandler=\"unused\"",r#"module="inventory"
handler="stock"
capabilities=["channel"]
hooks={before_tool=[{module="inventory",handler="tool",capabilities=["channel"]}],after_tool=[{module="inventory",handler="tool",capabilities=["channel"]}]}"#)
        .replace("[[role.model]]","[[role.tool]]\nid='request_input'\nactions=['view','call']\n[[role.model]]")
        .replace("tools=[\"stock\"]","tools=['stock','request_input']")
        .replace("[agent.context]",r#"[agent.hooks]
before_tool=[{module="inventory",handler="agent",capabilities=["channel"]}]
after_tool=[{module="inventory",handler="agent",capabilities=["channel"]}]
[agent.task_hooks]
before_tool=[{module="inventory",handler="guard",capabilities=["channel"]}]
after_tool=[{module="inventory",handler="audit",capabilities=["channel"]}]
[agent.context]"#)
        + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n");
    let result=run_project(&source,r#"
        const guard={module:"inventory",handler:"guard"};
        const audit={module:"inventory",handler:"audit"};
        const builder=Task.builder().setMessage("ok");
        const plain=builder.build();
        expect(TypeError,()=>builder.onBeforeTool(()=>{}));
        expect(TypeError,()=>builder.onBeforeTool(["inventory","guard"]));
        expect(TypeError,()=>builder.onBeforeTool({...guard,capabilities:["volume"]}));
        expect(TypeError,()=>builder.onAfterTool({...audit,handler:""}));
        for(const target of [audit,{...guard,handler:"stock"},{...guard,module:"other"}]){
            const bad=Task.builder().setMessage("no").onBeforeTool(target).build();
            expect(AccessDeniedError,()=>a.tasks.create(bad));
        }
        check(!a.tasks.find().length && !a.contexts.find().length,"no partial writes");
        builder.onBeforeTool(guard).onAfterTool(audit);
        expect(TypeError,()=>builder.onBeforeTool(guard));
        guard.handler="changed";
        const selected=builder.build();
        expect(AccessDeniedError,()=>b.tasks.create(selected));
        check(!b.tasks.find().length && !b.contexts.find().length,"agent-specific hooks");
        b.tasks.create(plain);
        const trace=Channel.get("audit");
        async function verify(t,order,result) {
            a.run(t);
            await t.wait();
            check(t.status==="completed" && t.result.message.content===result,"result "+order);
            for(const key of order.split(" ")) check(trace.tryRecv()?.getField(key),"expected "+key);
            check(trace.tryRecv()===undefined,"extra hook");
        }
        const denied='{"error":{"code":"TOOL_ACCESS_DENIED"}}';
        await verify(a.tasks.create(plain),"tool-before agent-before body agent-after tool-after","ok");
        const order="tool-before agent-before guard body audit-success agent-after tool-after";
        await verify(a.tasks.create(selected),order,"ok");
        const parent=a.tasks.create(selected);
        await verify(parent.subtasks.create(selected),order,"ok");
        await verify(parent.subtasks.create(Task.builder().setMessage("deny").build()),
            "tool-before agent-before guard audit-denied agent-after tool-after",denied);
        await verify(a.tasks.create(builder.setMessage("ask").build()),
            "agent-before guard audit-denied agent-after",denied);
        await parent.cancel();
    "#,Some(r#"
        async function mark(key) {
            await Channel.get("audit").send(Message.builder().setField(key,Bytes.copyFrom(new Uint8Array([1]))).build());
        }
        export async function stock({sku}) {await mark("body");return sku;}
        export function tool(c) {return mark("tool-"+c.phase);}
        export function agent(c) {return mark("agent-"+c.phase);}
        export async function guard(c) {
            if(c.task.id!==c.executionId || c.subject!==Access.current().executor.id ||
                typeof Volume!=="undefined") throw Error("wrong task context");
            await mark("guard");
            if(c.arguments.sku!=="ok") return c.deny("blocked");
        }
        export function audit(c) {return mark("audit-"+c.outcome);}
    "#)).await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn approvals_suspend_one_call_recheck_permissions_and_resume_once() -> Result<()> {
    let server = stock_server().await?;
    let source = with_audit(
        publishing()
            .replace(
                "https://example.invalid",
                &format!("http://{}", server.local_addr()),
            )
            .replace(
                "module=\"app\"\nhandler=\"unused\"",
                r#"module="inventory"
handler="stock"
capabilities=["channel"]
max_concurrent=1
approval="always"
hooks={before_tool=[{module="inventory",handler="first"}]}"#,
            )
            .replace(
                "[[role.model]]",
                "[[role.tool]]\nid='request_input'\nactions=['view','call']\n[[role.model]]",
            )
            .replace("tools=[\"stock\"]", "tools=['stock','request_input']")
            .replace(
                "[agent.context]",
                r#"[agent.hooks]
before_tool=[{module="inventory",handler="second"}]
after_tool=[{module="inventory",handler="audit",capabilities=["channel"]}]
[agent.approval]
timeout='3s'
on_timeout="reject"
[agent.context]"#,
            )
            + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n",
    );
    let inventory = r#"
        async function mark(key) {
            await Channel.get("audit").send(Message.builder().setField(key,Bytes.copyFrom(new Uint8Array([1]))).build());
        }
        export async function stock({sku}) {await mark("body-"+sku);return sku;}
        export function first(c) {if(c.arguments.sku==="A") return c.requestApproval("first");}
        export function second(c) {
            if(c.arguments.sku==="deny")return c.deny("blocked");
            if(c.arguments.sku==="A")return c.requestApproval("second");
        }
        export function audit(c) {return mark(c.callId+"-"+c.outcome);}
    "#;
    run_project(
        &source,
        r#"
        const t=a.run(a.tasks.create(Task.builder().setMessage("A").build()));
        await t.wait();
        const [item]=t.approvals.find();
        try {await item.approve();throw Error("accepted");}
        catch(e){if(!(e instanceof AccessDeniedError))throw e;}
        check(item.status==="pending","separate right");
        await t.cancel();
        check(item.status==="canceled","cancel");
    "#,
        Some(inventory),
    )
    .await?;
    let granted = source.replace("\"manage\"", "\"manage\",\"approve\",\"send\"");
    run_project(&granted,r#"
        const trace=Channel.get("audit");
        const launch=sku=>a.run(a.tasks.create(Task.builder().setMessage(sku).setLimits({maxSteps:2,maxToolCalls:1}).build()));
        const events=(t,type)=>t.events.find({filter:e=>e.type===type}).map(e=>e.data);
        async function stale(item) {
            try {await item.approve();throw Error("accepted stale decision");}
            catch(e){if(e.code!=="TASK_INVALID_STATE")throw e;}
        }
        expect(TypeError,()=>Task.builder().setApproval("never"));
        const t=launch("A");
        await t.wait();
        const [item]=t.approvals.find({filter:x=>x.status==="pending"});
        check(t.status==="approvalRequired" && item.taskId===t.id && item.tool==="stock" &&
            item.arguments.sku==="A" && Object.isFrozen(item.arguments) && item.reason==="first\nsecond" &&
            item.expiresAt-item.createdAt===3000 && events(t,"approvalRequired")[0].approvalId===item.id &&
            events(t,"toolCall")[0].callId===item.callId && t.approvals.find().length===1,"snapshot");
        expect(ReferenceError,()=>t.approvals.get("missing"));
        check(!trace.tryRecv() && !a.stats.running && a.stats.waiting===1,"no side effects");
        const denied=launch("deny");
        await denied.wait();
        check(denied.status==="completed" && !denied.approvals.find().length &&
            trace.tryRecv().getField(events(denied,"toolCall")[0].callId+"-denied"),"later veto");
        const rejected=launch("B");
        await rejected.wait();
        const [other]=rejected.approvals.find();
        await other.reject("not allowed");
        await rejected.wait();
        check(rejected.status==="completed" && other.status==="rejected" && events(rejected,"approvalRejected")[0].reason==="not allowed" &&
            events(rejected,"toolResult")[0].result.error.code==="TOOL_ACCESS_DENIED" &&
            trace.tryRecv().getField(other.callId+"-denied"),"reject");
        await stale(other);
        await t.approvals.get(item.id).approve();
        await stale(item);
        await t.wait();
        check(t.status==="completed" && t.result.message.content==="A" && item.status==="approved" &&
            t.usage.toolCalls===1 && t.usage.steps===2 && events(t,"toolCall").length===1 &&
            events(t,"toolResult")[0].callId===item.callId && events(t,"approvalGranted").length===1 &&
            trace.tryRecv().getField("body-A") && trace.tryRecv().getField(item.callId+"-success") && !trace.tryRecv(),"once");
        const parent=a.tasks.create(Task.builder().setMessage("parent").setApproval("always").build());
        const ask=a.run(parent.subtasks.create(Task.builder().setMessage("ask").build()));
        await ask.wait();
        const [q]=ask.approvals.find();
        check(q.tool==="request_input" && !events(ask,"inputRequired").length,"approve before asking");
        await q.approve();
        await ask.wait();
        check(ask.status==="inputRequired" && events(ask,"inputRequired")[0].callId===q.callId,"ask");
        await ask.send({message:"here"});
        await ask.wait();
        check(ask.status==="completed" && trace.tryRecv().getField(q.callId+"-success"),"answer");
        await parent.cancel();
        const pair=a.run(a.tasks.create(Task.builder().setMessage("pair").setLimits({maxSteps:2,maxToolCalls:2}).build()));
        await pair.wait();
        const [first]=pair.approvals.find();
        await first.approve();
        await pair.wait();
        const second=pair.approvals.find()[1];
        await stale(first);
        check(pair.status==="approvalRequired" && second.status==="pending" && second.callId!==first.callId &&
            second.arguments.sku==="other" && trace.tryRecv().getField("body-pair") &&
            trace.tryRecv().getField(first.callId+"-success") && !trace.tryRecv(),"distinct decisions");
        await second.reject("blocked");
        await pair.wait();
        check(pair.status==="completed" && events(pair,"toolResult").map(r=>r.toolCallId).join()==="provider,second" &&
            trace.tryRecv().getField(second.callId+"-denied") && !trace.tryRecv(),"pair order");
        const c=launch("C");
        await c.wait();
        const [cancel]=c.approvals.find();
        await c.cancel();
        await stale(cancel);
        check(cancel.status==="canceled" && (await trace.recv()).getField(cancel.callId+"-canceled"),"late");
    "#,Some(inventory)).await?;
    let result = run_project(
        &granted.replace("timeout='3s'", "timeout='50ms'"),
        r#"
        const t=a.run(a.tasks.create(Task.builder().setMessage("A").build()));
        await a.drain();
        const [item]=t.approvals.find();
        check(t.status==="completed" && item.status==="expired" &&
            t.events.find({filter:e=>e.type==="approvalExpired"}).length===1 &&
            Channel.get("audit").tryRecv().getField(item.callId+"-denied"),"timeout");
        try {await item.approve();throw Error("accepted expired");}
        catch(e){if(e.code!=="TASK_INVALID_STATE")throw e;}
    "#,
        Some(inventory),
    )
    .await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn filtered_tools_cannot_be_restored_by_tasks_or_forks() -> Result<()> {
    let source = publishing()
        .replace("\"manage\"", "\"manage\",\"fork\"")
        .replace(
            "[agent.context]",
            "[agent.permissions]\nallow_open_world=false\n[agent.context]",
        );
    run_with(&source,r#"
        check(!a.tools.length,"unknown world is open");
        expect(AccessDeniedError,()=>a.fork({tools:["stock"]}));
        expect(AccessDeniedError,()=>a.tasks.create(Task.builder().setMessage("x").setTools(["stock"]).build()));
    "#).await
}

#[tokio::test]
async fn sensitive_approval_keeps_details_out_of_events_and_observers() -> Result<()> {
    let server = stock_server().await?;
    let source=with_audit(publishing()
        .replace("https://example.invalid",&format!("http://{}",server.local_addr()))
        .replace("module=\"app\"\nhandler=\"unused\"",r#"module="inventory"
handler="stock"
approval="never"
context=["call_id","emit"]
annotations={read_only=true,sensitive=true,open_world=false}
hooks={before_tool=[{module="inventory",handler="check"}],after_tool=[{module="inventory",handler="audit",capabilities=["channel"]}]}"#)
        .replace("[agent.context]",r#"[agent.approval]
sensitive=true
[agent.context]"#)
        + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n");
    let inventory = r#"
        export function check(c) {
            if(c.arguments.sku==="private-arg") return c.requestApproval("private-reason");
        }
        export function stock({sku},ctx) {
            if(sku!=="private-arg" || !ctx.callId || ctx.emit) throw Error("arguments or context");
            return "private-result";
        }
        export async function audit(c) {
            if(!c.sensitive || "arguments" in c || "result" in c || JSON.stringify(c).includes("private-"))
                throw Error("observer leak");
            await Channel.get("audit").send(Message.builder().setField(c.outcome,Bytes.copyFrom(new Uint8Array([1]))).build());
        }
    "#;
    run_project(
        &source,
        r#"
        const t=a.run(a.tasks.create(Task.builder().setMessage("protected").build()));
        await t.wait();
        const [item]=t.approvals.find();
        check(item.status==="pending" && !("arguments" in item) && !("reason" in item) &&
            !JSON.stringify(t.events.find()).includes("private-"),"view only");
        await t.cancel();
    "#,
        Some(inventory),
    )
    .await?;
    let granted = source.replace("\"manage\"", "\"manage\",\"approve\",\"fork\"");
    let result=run_project(&granted,r#"
        const child=a.fork();
        const trace=Channel.get("audit");
        const t=child.tasks.create(Task.builder().setMessage("protected").build());
        const sub=t.events.subscribe();
        child.run(t);
        const live=[];
        for await(const event of sub) live.push(event);
        const [item]=t.approvals.find();
        check(live.at(-1).type==="approvalRequired" && live.at(-1).data.approvalId===item.id &&
            !JSON.stringify(live).includes("private-"),"live subscription");
        check(item.reason==="private-reason" && item.arguments.sku==="private-arg" &&
            Object.isFrozen(item.arguments),"approver");
        await t.approvals.get(item.id).approve();
        await t.wait();
        check(t.status==="completed" && t.result.message.content==="received" &&
            trace.tryRecv().getField("success"),"original payload reaches model");
        const events=t.events.find();
        check(!JSON.stringify(events).includes("private-"),"history");
        for (const type of ["toolCall","approvalRequired","toolResult"]) {
            const data=events.find(e=>e.type===type).data;
            check(data.sensitive && data.callId===item.callId &&
                !("arguments" in data || "reason" in data || "result" in data),"safe event "+type);
        }
        const other=child.run(child.tasks.create(Task.builder().setMessage("policy").build()));
        await other.wait();
        check(other.status==="approvalRequired","inherited policy overrides never without hook");
        await other.approvals.find()[0].reject("private-denial");
        await other.wait();
        check(other.status==="completed" && !JSON.stringify(other.events.find()).includes("private-") &&
            trace.tryRecv().getField("denied"),"safe denial");
        await child.dispose();
    "#,Some(inventory)).await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn ready_responses_survive_approval_and_skip_input_and_execution() -> Result<()> {
    let server = stock_server().await?;
    let source = with_audit(
        publishing()
            .replace("\"manage\"", "\"manage\",\"approve\"")
            .replace(
                "https://example.invalid",
                &format!("http://{}", server.local_addr()),
            )
            .replace(
                "module=\"app\"\nhandler=\"unused\"",
                r#"module="inventory"
handler="stock"
capabilities=["channel"]
annotations={sensitive=true}
hooks={before_tool=[{module="inventory",handler="cache",capabilities=["channel"]}]}"#,
            )
            .replace(
                "[[role.model]]",
                "[[role.tool]]\nid='request_input'\nactions=['view','call']\n[[role.model]]",
            )
            .replace("tools=[\"stock\"]", "tools=['stock','request_input']")
            .replace(
                "[agent.context]",
                r#"[agent.hooks]
before_tool=[{module="inventory",handler="policy"}]
after_tool=[{module="inventory",handler="audit",capabilities=["channel"]}]
[agent.task_hooks]
before_tool=[{module="inventory",handler="answerInput"},{module="inventory",handler="invalidInput"}]
[agent.context]"#,
            )
            + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n",
    );
    let result=run_project(&source,r#"
        const trace=Channel.get("audit");
        const events=(task,kind)=>task.events.find({filter:e=>e.type===kind}).map(e=>e.data);
        function launch(name,builder=Task.builder()) {
            return a.run(a.tasks.create(builder.setMessage(name).setLimits({maxSteps:2,maxToolCalls:1}).build()));
        }
        for(const decision of ["approve","reject","cancel"]) {
            const t=launch("protected");
            await t.wait();
            const [item]=t.approvals.find();
            check(t.status==="approvalRequired" && item.reason==="confirm" &&
                trace.tryRecv().getField("cache") && !trace.tryRecv(),"wait before result");
            if(decision==="cancel") {
                await t.cancel();
                check((await trace.recv()).getField(item.callId+"-canceled") &&
                    !events(t,"toolResult").length,"canceled response");
                continue;
            }
            if(decision==="approve")await item.approve();
            else await item.reject("no");
            await t.wait();
            const [result]=events(t,"toolResult");
            const accepted=decision==="approve";
            check(t.status==="completed" && t.usage.steps===2 && t.usage.toolCalls===1 &&
                events(t,"toolCall").length===1 && events(t,"toolResult").length===1 &&
                result.callId===item.callId && !JSON.stringify(t.events.find()).includes("private-"),"one call");
            check(accepted ? result.outcome==="responded" && t.result.message.content==="received"
                           : result.error.code==="TOOL_ACCESS_DENIED","response or refusal");
            check(trace.tryRecv().getField(item.callId+(accepted?"-responded":"-denied")) && !trace.tryRecv(),
                "no handler or repeated checks");
        }
        const t=launch("ask",Task.builder().setApproval("always")
            .onBeforeTool({module:"inventory",handler:"answerInput"}));
        await t.wait();
        const [q]=t.approvals.find();
        await q.approve();
        await t.wait();
        check(t.status==="completed" && t.result.message.content==="here" &&
            t.messages.find().length===2 && !events(t,"inputRequired").length &&
            events(t,"toolResult")[0].result==="here" && trace.tryRecv().getField(q.callId+"-responded"),
            "answer without a user message");
        const bad=launch("ask",Task.builder().onBeforeTool({module:"inventory",handler:"invalidInput"}));
        await bad.wait();
        check(bad.status==="completed" && events(bad,"toolResult")[0].result.error.code==="TOOL_ACCESS_DENIED" &&
            !events(bad,"inputRequired").length,"text only");
    "#,Some(r#"
        async function mark(key) {
            await Channel.get("audit").send(Message.builder().setField(key,Bytes.copyFrom(new Uint8Array([1]))).build());
        }
        export function stock() {return mark("unexpected");}
        export async function cache(c) {
            await mark("cache");
            return c.respond("private-result");
        }
        export function policy(c) {
            if(c.tool.id==="request_input")return c.allow();
            return c.requestApproval("confirm");
        }
        export function answerInput(c) {return c.respond("here");}
        export function invalidInput(c) {return c.respond(42);}
        export function audit(c) {
            if(c.started || c.respond || (c.sensitive && ("result" in c || "arguments" in c)))throw Error("snapshot");
            if(!c.sensitive && c.outcome==="responded" && c.result!=="here") throw Error("result");
            return mark(c.callId+"-"+c.outcome);
        }
    "#)).await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn a2a_routes_messages_continuations_and_terminal_states() -> Result<()> {
    use http::{
        Router, Server,
        http::HeaderMap,
        routing::{get, post},
    };
    use serde_json::{Value, json};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let cards = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let count = cards.clone();
    let card = get(move |headers: HeaderMap| async move {
        count.fetch_add(1, Ordering::Relaxed);
        assert_eq!(headers["a2a-version"], "1.0");
        let host = headers["host"].to_str().unwrap();
        json!({"supportedInterfaces":[
            {"url":"https://other.invalid/rpc","protocolVersion":"1.0","protocolBinding":"JSONRPC"},
            {"url":format!("http://{host}/rpc"),"protocolVersion":"1.0","protocolBinding":"JSONRPC","tenant":"store"}
        ]}).to_string()
    });
    let count = calls.clone();
    let rpc = post(move |headers: HeaderMap, body: String| async move {
        count.fetch_add(1, Ordering::Relaxed);
        assert_eq!(headers["a2a-version"], "1.0");
        assert_eq!(headers["authorization"], "Bearer test-only");
        assert!(!body.contains("private"));
        let request: Value = serde_json::from_str(&body).unwrap();
        let params = &request["params"];
        let m = &params["message"];
        assert_eq!(request["method"], "SendMessage");
        assert_eq!(request["jsonrpc"], "2.0");
        assert_eq!(params["tenant"], "store");
        assert_eq!(m["role"], "ROLE_USER");
        assert_eq!(m["messageId"], request["id"]);
        let input = m["parts"][0]["text"].as_str().unwrap();
        if matches!(input, "north" | "mismatch") {
            assert_eq!(m["contextId"], "ctx");
            assert_eq!(m["taskId"], "remote");
        } else if matches!(input, "v2" | "oversize" | "duplicate" | "quota") {
            assert_eq!(m["contextId"], "ctx");
            assert!(m.get("taskId").is_none());
        } else if input == "again" {
            assert_eq!(m["contextId"], "chat");
            assert!(m.get("taskId").is_none());
        } else {
            assert!(m.get("taskId").is_none() && m.get("contextId").is_none());
        }
        let reply =
            |text: &str| json!({"role":"ROLE_AGENT","messageId":"agent-1","parts":[{"text":text}]});
        let mut task =
            json!({"id":"remote","contextId":"ctx","status":{"state":"TASK_STATE_COMPLETED"}});
        match input{
            "v1"|"v2"|"oversize"|"duplicate"|"quota"=>{
                task["artifacts"]=json!([{"artifactId":"report","name":"report.txt","parts":[{"text":input}]}]);
                if input=="duplicate" {
                    task["artifacts"].as_array_mut().unwrap().push(json!({"artifactId":"report","parts":[{"text":"other"}]}));
                }
            },
            "ask"=>task["status"]=json!({"state":"TASK_STATE_INPUT_REQUIRED","message":reply("Where?")}),
            "north"=>task["artifacts"]=json!([{"artifactId":"1","parts":[{"text":"in "},{"text":"stock"}]}]),
            "mismatch"=>task["id"]=json!("changed"),
            "reject"=>task["status"]["state"]=json!("TASK_STATE_REJECTED"),
            "cancel"=>task["status"]["state"]=json!("TASK_STATE_CANCELED"),
            "fail"=>task["status"]["state"]=json!("TASK_STATE_FAILED"),
            "bad"=>return json!({"id":"wrong","jsonrpc":"2.0","result":{"message":reply("bad")}}).to_string(),
            "error"=>return json!({"id":request["id"],"jsonrpc":"2.0","error":{"code":-32603,"message":"private reason"}}).to_string(),
            "hello"|"again"=>{
                let mut message=reply("hi");
                message["contextId"]=json!("chat");
                return json!({"id":request["id"],"jsonrpc":"2.0","result":{"message":message}}).to_string()
            },
            _=>panic!("unexpected input"),
        }
        json!({"id":request["id"],"jsonrpc":"2.0","result":{"task":task}}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/card", card).route("/rpc", rpc),
        Default::default(),
    )
    .await?;
    let source = delegation()
        .replace("\"emit\",\"manage\"", "\"emit\",\"send\",\"manage\"")
        .replace(
            "id=\"b\"\nmodel=\"chat\"\ninstruction=\"Help\"\nroles=[\"worker\"]",
            &format!(
                r#"id="b"
[agent.artifacts]
volume = "reports"
[agent.a2a]
card_url="http://{}/card"
http_client="transport"
[[agent.access.http-client]]
id="transport"
actions=["request"]"#,
                server.local_addr()
            ),
        );
    let reports = tempfile::tempdir()?;
    let source = source.replace("[agent.limits]", "[agent.limits]\nmax_storage_size='4B'");
    let source = format!(
        "{source}\n[[http-client]]\nid='transport'\nheaders={{authorization='Bearer test-only'}}\n[[volume]]\nid='reports'\npath='{}'\n",
        reports.path().display()
    );
    let result=run_with(&source,r#"
        const request=key=>Task.builder().setMessage(key).setMetadata({note:"private"}).build();
        check(b.model===undefined && b.instruction===undefined && b.tools.length===0,"remote");
        const ctx=b.contexts.create(Context.builder().build());
        const direct=ctx.tasks.create(request("hello"));
        check(!direct.remoteId && direct.status==="created","lazy");
        await b.run(direct).wait();
        check(direct.result.message.content==="hi" && !direct.remoteId && direct.remoteContextId==="chat","direct");
        const again=b.run(ctx.tasks.create(request("again")));
        await again.wait();
        check(again.status==="completed" && again.remoteContextId==="chat" && !again.remoteId,"same context");
        check(direct.artifacts.find().length===0,"direct Message");
        const reports=b.contexts.create(Context.builder().build());
        const run=async request=>{
            const t=b.run(reports.tasks.create(request));
            await t.wait();
            return t;
        };
        const first=await run(request("v1"));
        const saved=first.artifacts.get("report.txt");
        const second=await run(request("v2"));
        const latest=reports.artifacts.get("report.txt");
        check(latest.version===1 && latest.id!==saved.id && latest.taskId===second.id &&
            latest.contextId===reports.id && latest.mimeType==="text/plain" && latest.size===2,"metadata");
        check(saved instanceof Artifact && Object.isFrozen(saved) && saved.checksum.length===64 &&
            await saved.text()==="v1" && await latest.text()==="v2","stable references");
        const bytes=await latest.read({offset:1,length:1});
        check(bytes instanceof Uint8Array && bytes.length===1 && bytes[0]===50,"read range");
        check(reports.artifacts.get("report.txt",{version:0}).id===saved.id &&
            first.artifacts.get("report.txt").version===0 &&
            reports.artifacts.find({filter:v=>v.name==="report.txt"}).length===2,"scope");
        expect(ReferenceError,()=>first.artifacts.get("report.txt",{version:1}));
        expect(ReferenceError,()=>ctx.artifacts.get("report.txt"));
        const events=second.events.find({filter:e=>e.type==="artifact"});
        check(events.length===1 && events[0].data.id===latest.id &&
            events[0].data.action==="created" && !JSON.stringify(events[0].data).includes("v2"),"event");
        const large=await run(Task.builder().setLimits({maxArtifactBytes:2}).setMessage("oversize").build());
        check(large.error.code==="STORAGE_LIMIT" && !large.artifacts.find().length,"size limit");
        const full=await run(request("quota"));
        check(full.error.code==="STORAGE_LIMIT" && await saved.text()==="v1","owner quota");
        const dup=await run(request("duplicate"));
        check(dup.error.code==="A2A_INVALID_RESPONSE" && reports.artifacts.find().length===2,"no partial publication");
        const root=a.tasks.create(request("private"));
        const t=root.subtasks.create(request("ask")).delegate(b);
        await t.wait();
        const q=root.events.find().at(-1).data;
        check(t.remoteId==="remote" && t.remoteContextId==="ctx" && q.question==="Where?","question");
        try {await root.send({message:"wrong",callId:"stale"});throw Error("accepted stale reply")}
        catch(e){if(e.code!=="TASK_INVALID_STATE")throw e;}
        await root.send({message:"north",callId:q.callId});
        await t.wait();
        const sends=t.events.find({filter:e=>e.type==="a2aSend"});
        check(t.result.message.content==="in stock" && t.usage.steps===2 &&
            sends.length===2 && sends[0].data.messageId!==sends[1].data.messageId,"continued");
        await root.cancel();
        const launch=key=>a.tasks.create(request(key)).delegate(b);
        const wrong=launch("ask");
        await wrong.wait();
        await wrong.send({message:"mismatch"});
        await wrong.wait();
        check(wrong.remoteId==="remote" && wrong.error.code==="A2A_INVALID_RESPONSE","changed remote id");
        for(const [key,status,code] of [["fail","failed","A2A_TASK_FAILED"],["cancel","canceled"],
            ["reject","rejected","A2A_REJECTED"],["bad","failed","A2A_INVALID_RESPONSE"],["error","failed","A2A_RPC_ERROR"]]){
            const task=launch(key);
            await task.wait();
            check(task.status===status && task.error?.code===code &&
                !JSON.stringify(task.events.find()).includes("private reason"),key);
        }
    "#).await;
    server.stop().await?;
    result?;
    assert_eq!(cards.load(Ordering::Relaxed), 1);
    assert_eq!(calls.load(Ordering::Relaxed), 16);
    let mut contents = std::fs::read_dir(reports.path().join("artifacts"))?
        .map(|entry| std::fs::read_to_string(entry?.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    contents.sort();
    assert_eq!(contents, ["v1", "v2"]);
    Ok(())
}

#[tokio::test]
async fn a2a_input_handler_replies_cancels_and_cannot_ask_back() -> Result<()> {
    use http::{
        Router, Server,
        http::HeaderMap,
        routing::{get, post},
    };
    use serde_json::{Value, json};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let model = stock_server().await?;
    let card = get(|headers: HeaderMap| async move {
        let host = headers["host"].to_str().unwrap();
        json!({"supportedInterfaces":[{"url":format!("http://{host}/rpc"),
            "protocolVersion":"1.0","protocolBinding":"JSONRPC"}]})
        .to_string()
    });
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let rpc = post(move |body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let data = request["params"]["message"]["parts"][0]["text"]
            .as_str()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(data).unwrap(),
            json!({"question":"Where?"})
        );
        let reply =
            |text: &str| json!({"role":"ROLE_AGENT","messageId":"answer","parts":[{"text":text}]});
        let result = match calls.fetch_add(1, Ordering::Relaxed) {
            0 => json!({"message":reply(r#"{"action":"answer","message":"east"}"#)}),
            1 => json!({"message":reply(r#"{"action":"cancel"}"#)}),
            _ => {
                json!({"task":{"id":"foreign","contextId":"ctx","status":{"state":"TASK_STATE_INPUT_REQUIRED","message":reply("Again?")}}})
            }
        };
        json!({"id":request["id"],"jsonrpc":"2.0","result":result}).to_string()
    });
    let remote = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/card", card).route("/rpc", rpc),
        Default::default(),
    )
    .await?;
    let source=delegated_input(&model)
        .replace("max_queue_size=1","max_queue_size=5")
        .replace("[agent.context]","[agent.input]\nhandler='b'\n[agent.context]")
        .replace("id=\"b\"\nmodel=\"chat\"\ninstruction=\"Help\"\nroles=[\"worker\"]\n\ntools=['request_input']",
            &format!("id='b'\n[agent.a2a]\ncard_url='http://{}/card'",remote.local_addr()));
    let result=run_with(&source,r#"
        const tasks=[1,2,3].map(()=>a.run(a.tasks.create(Task.builder().setMessage("ask").build())));
        await a.drain();
        const code=t=>t.events.find().at(-1).data.code;
        check(tasks.some(t=>t.result?.message.content==="east"),"received remote decision");
        check(tasks.some(t=>code(t)==="INPUT_HANDLER_CANCELED"),"explicit cancel");
        check(tasks.some(t=>code(t)==="INPUT_HANDLER_FAILED") &&
            tasks.every(t=>t.subtasks.find().length===1),"no recursive input");
    "#).await;
    remote.stop().await?;
    model.stop().await?;
    result?;
    assert_eq!(count.load(Ordering::Relaxed), 3);
    Ok(())
}

#[tokio::test]
async fn a2a_polls_recovers_and_confirms_cancel_without_replaying_messages() -> Result<()> {
    use http::{
        Router, Server,
        http::{HeaderMap, StatusCode},
        routing::{get, post},
    };
    use serde_json::{Value, json};
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
    };
    let card = get(|headers: HeaderMap| async move {
        let host = headers["host"].to_str().unwrap();
        json!({"supportedInterfaces":[{"url":format!("http://{host}/rpc"),
            "protocolVersion":"1.0","protocolBinding":"JSONRPC","tenant":"test"}]})
        .to_string()
    });
    let requests = Arc::new(Mutex::new(BTreeMap::new()));
    let log = requests.clone();
    let rpc = post(move |body: String| async move {
        let r: Value = serde_json::from_str(&body).unwrap();
        let method = r["method"].as_str().unwrap();
        let params = &r["params"];
        assert_eq!(params["tenant"], "test");
        let key = if method == "SendMessage" {
            assert_eq!(params["configuration"]["returnImmediately"], true);
            params["message"]["parts"][0]["text"].as_str().unwrap()
        } else {
            params["id"].as_str().unwrap()
        };
        let count = {
            let mut counts = log.lock().unwrap();
            let entry = counts.entry(format!("{method}:{key}")).or_insert(0);
            *entry += 1;
            *entry
        };
        let unavailable = (StatusCode::SERVICE_UNAVAILABLE, String::new());
        let fault = |code: i32| {
            (
                StatusCode::OK,
                json!({"jsonrpc":"2.0","id":r["id"],"error":{"code":code,"message":"private"}})
                    .to_string(),
            )
        };
        let mut t = json!({"id":key,"contextId":"ctx","status":{"state":"TASK_STATE_SUBMITTED"}});
        match (method, key) {
            ("SendMessage", "blind" | "continue") => return unavailable,
            ("SendMessage", "early") => {
                tokio::time::sleep(std::time::Duration::from_millis(40)).await
            }
            ("SendMessage", "ask" | "race" | "unsupported" | "unknown" | "cancel-lost") => {
                t["status"] = json!({"state":"TASK_STATE_INPUT_REQUIRED","message":{
                    "messageId":"q1","role":"ROLE_AGENT","parts":[{"text":"Where?"}]}});
            }
            ("SendMessage", _) => {}
            ("GetTask", "poll") if count == 1 => return unavailable,
            ("GetTask", "poll") if count <= 3 => t["status"]["state"] = json!("TASK_STATE_WORKING"),
            ("GetTask", "poll" | "ask" | "race") => {
                t["status"]["state"] = json!("TASK_STATE_COMPLETED");
                t["artifacts"] = json!([{"artifactId":"out","parts":[{"text":"done"}]}]);
            }
            ("GetTask", "cancel-lost") => t["status"]["state"] = json!("TASK_STATE_CANCELED"),
            ("GetTask", "other") => t["contextId"] = json!("wrong"),
            ("GetTask", "unknown") => return unavailable,
            ("GetTask", _) => t["status"]["state"] = json!("TASK_STATE_WORKING"),
            ("CancelTask", "race") => return fault(-32002),
            ("CancelTask", "unsupported") => return fault(-32601),
            ("CancelTask", "cancel-lost" | "unknown") => return unavailable,
            ("CancelTask", _) => t["status"]["state"] = json!("TASK_STATE_CANCELED"),
            _ => panic!("unexpected method"),
        }
        let result = if method == "SendMessage" {
            json!({"task":t})
        } else {
            t
        };
        (
            StatusCode::OK,
            json!({"jsonrpc":"2.0","id":r["id"],"result":result}).to_string(),
        )
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/card", card).route("/rpc", rpc),
        Default::default(),
    )
    .await?;
    let source = remote_source(server.local_addr());
    let result=run_with(&source,r#"
        const request=key=>Task.builder().setMessage(key).build();
        const launch=key=>a.tasks.create(request(key)).delegate(b);
        const poll=launch("poll");
        await poll.wait();
        const changes=poll.events.find({filter:e=>e.type==="a2aStatus"});
        check(poll.result.message.content==="done" && poll.usage.steps===1 &&
            changes.length===2 && changes[1].data.state==="TASK_STATE_WORKING","poll and retry");
        const blind=launch("blind");
        await blind.wait();
        check(blind.status==="failed" && !blind.remoteId,"failed before id");
        const other=launch("other");
        await other.wait();
        check(other.error.code==="A2A_INVALID_RESPONSE" && other.remoteContextId==="ctx","other context");
        const ask=launch("ask");
        await ask.wait();
        await ask.send({message:"continue"});
        await ask.wait();
        check(ask.result.message.content==="done" && ask.usage.steps===2,"recovered continuation");
        const early=launch("early");
        for await(const e of early.events) if(e.type==="a2aSend")break;
        await Promise.all([early.cancel(),early.cancel()]);
        check(early.status==="canceled" && early.cancelStatus==="confirmed","cancel before remote ID");
        const root=a.tasks.create(request("root"));
        const child=root.subtasks.create(request("tree")).delegate(b);
        for await(const e of child.events) if(e.type==="a2aStatus")break;
        await root.cancel();
        await child.wait();
        check(root.status==="canceled" && child.cancelStatus==="confirmed","tree");
        for(const [key,decision,state] of [
            ["race","rejected","completed"],["cancel-lost","confirmed","canceled"],
            ["unsupported","unsupported","inputRequired"],["unknown","unknown","inputRequired"]]){
            const t=launch(key);
            await t.wait();
            await t.cancel();
            check(t.status===state && t.cancelStatus===decision,key);
            if(key==="race")check(t.result.message.content==="done","race result");
        }
    "#).await;
    server.stop().await?;
    result?;
    let log = requests.lock().unwrap();
    assert_eq!(log["GetTask:poll"], 4);
    assert_eq!(log["GetTask:unknown"], 3);
    for method in [
        "SendMessage:blind",
        "SendMessage:continue",
        "SendMessage:poll",
        "CancelTask:early",
        "CancelTask:tree",
        "CancelTask:cancel-lost",
    ] {
        assert_eq!(log[method], 1, "{method}");
    }
    Ok(())
}

fn remote_source(address: std::net::SocketAddr) -> String {
    delegation()
        .replace("\"emit\",\"manage\"", "\"emit\",\"send\",\"manage\"")
        .replace(
            "id=\"b\"\nmodel=\"chat\"\ninstruction=\"Help\"\nroles=[\"worker\"]",
            &format!("id='b'\n[agent.a2a]\ncard_url='http://{}/card'", address),
        )
}

#[tokio::test]
async fn a2a_sends_only_selected_versions_and_imports_files_and_data() -> Result<()> {
    use http::{
        Router, Server,
        http::HeaderMap,
        routing::{get, post},
    };
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    let sent = Arc::new(Mutex::new(Vec::new()));
    let log = sent.clone();
    let card = get(|headers: HeaderMap| async move {
        let host = headers["host"].to_str().unwrap();
        json!({"defaultInputModes":["text/plain","application/*"],
            "supportedInterfaces":[{"url":format!("http://{host}/rpc"),"protocolVersion":"1.0","protocolBinding":"JSONRPC"}]}).to_string()
    });
    let rpc = post(move |body: String| async move {
        let r: Value = serde_json::from_str(&body).unwrap();
        let m = &r["params"]["message"];
        let key = m["parts"][0]["text"].as_str().unwrap();
        log.lock().unwrap().push(key.to_owned());
        let mut task =
            json!({"id":"job","contextId":"ctx","status":{"state":"TASK_STATE_COMPLETED"}});
        if key == "check" || key == "direct" {
            assert_eq!(
                m["parts"],
                json!([{"text":key},{"raw":"AP8q","filename":"x.bin","mediaType":"application/octet-stream"}])
            );
            assert!(!body.contains("private"));
        } else if key == "json" {
            assert_eq!(
                m["parts"][1],
                json!({"data":{"qty":17},"filename":"x.json","mediaType":"application/json"})
            );
        } else {
            assert_eq!(m["parts"], json!([{"text":key}]));
        }
        let result = json!({"artifactId":"file","parts":[{"raw":"AP8=","mediaType":"application/octet-stream","filename":"out.bin"}]});
        match key {
            "check" => {
                task["status"] = json!({"state":"TASK_STATE_INPUT_REQUIRED",
                "message":{"role":"ROLE_AGENT","messageId":"q","parts":[{"text":"continue?"}]}})
            }
            "yes" => {
                assert_eq!(m["taskId"], "job");
                task["artifacts"] =
                    json!([result,{"artifactId":"summary","parts":[{"text":"done"}]}]);
            }
            "direct" | "size" => task["artifacts"] = json!([result]),
            "json" => return json!({"jsonrpc":"2.0","id":r["id"],"result":{"message":{
                "role":"ROLE_AGENT","messageId":"m","parts":[{"data":null},{"text":"ok"},{"filename":"s.json","data":"null"}]
            }}}).to_string(),
            "status" => task["status"]["message"] = json!({"role":"ROLE_AGENT","messageId":"m","parts":[{"data":[true]}]}),
            "json-size" => task["artifacts"] = json!([result,{"artifactId":"data","parts":[{"data":null}]}]),
            "json-mixed" => task["artifacts"] = json!([result,{"artifactId":"data","parts":[{"data":1},{"data":2}]}]),
            "invalid" | "mixed" | "path" => {
                let bad = match key {
                    "invalid" => json!({"raw":"**"}),
                    "path" => json!({"raw":"AA==","filename":"../secret"}),
                    _ => json!({"raw":"AA==","text":"x"}),
                };
                task["artifacts"] = json!([result,{"artifactId":"bad","parts":[bad]}]);
            }
            _ => panic!("unexpected request"),
        }
        json!({"jsonrpc":"2.0","id":r["id"],"result":{"task":task}}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/card", card).route("/rpc", rpc),
        Default::default(),
    )
    .await?;
    let source = remote_source(server.local_addr()).replace(
        "[[instance.scheduler]]",
        "[[instance.access.agent]]\nid='other'\nactions=['view','run']\n[[instance.scheduler]]",
    ) + &format!(
        "\n[[agent]]\nid='other'\n[agent.a2a]\ncard_url='http://{}/card'\n",
        server.local_addr()
    );
    let result=run_with(&source,r#"
        const ctx=a.contexts.create(Context.builder().build());
        const put=(name,mime)=>ctx.artifacts.create(Artifact.builder().setName(name)
            .setData(new Uint8Array([0,255,42])).setMimeType(mime).setMetadata({note:"private"}).build());
        const v=await put("x.bin","application/octet-stream");
        const draft=Task.builder().setMessage("check").setArtifacts([v],b);
        const request=draft.build();
        expect(TypeError,()=>draft.setArtifacts([v],a));
        expect(TypeError,()=>draft.setArtifacts([v],"b"));
        const blocked=f=>{try{f();throw Error("sent without consent")}catch(e){if(e.code!=="ARTIFACT_REMOTE_UNSUPPORTED")throw e;}};
        blocked(()=>Agent.get("other").tasks.create(request));
        const wrong=a.tasks.create(Task.builder().setMessage("private").setArtifacts([v],Agent.get("other")).build());
        blocked(()=>wrong.delegate(b));
        await wrong.cancel();
        blocked(()=>b.tasks.create(draft.setArtifacts([v]).build()));
        const next=await ctx.artifacts.create(Artifact.builder().setName("x.bin").setData("private").build());
        const t=a.tasks.create(request).delegate(b);
        await t.wait();
        check(t.status==="inputRequired","question");
        await t.send({message:"yes"});
        await t.wait();
        check(t.result.message.content==="done" && t.artifacts.find().length===2,"mixed results");
        const file=t.artifacts.get("out.bin");
        check(file.mimeType==="application/octet-stream" && (await file.read()).join(",")==="0,255","raw bytes");
        check(!JSON.stringify(t.events.find()).includes("AP8"),"payload in events");
        const run=async (key,inputs=[],limit=20)=>{
            const task=b.run(b.tasks.create(Task.builder().setMessage(key).setLimits({maxArtifactBytes:limit})
                .setArtifacts(inputs,b).build()));
            await task.wait();
            return task;
        };
        const direct=await run("direct",[v]);
        check(direct.result.message.content==="" && direct.artifacts.get("out.bin").size===2,"binary only");
        const items=await ctx.artifacts.create(Artifact.builder().setName("x.json").setData({qty:17}).build());
        const answer=await run("json",[items]);
        check(answer.result.message.content==="ok" && answer.artifacts.get("data.json").mimeType==="application/json" &&
            await answer.artifacts.get("data.json").json()===null && await answer.artifacts.get("s.json").json()==="null","typed values");
        const status=await run("status");
        check(status.result.message.content==="" && (await status.artifacts.get("data.json").json())[0]===true,"status data");
        for (const [key,inputs,max,code] of [
            ["path_out",[await put("../private","text/plain")],20,"A2A_UNSUPPORTED_PART"],
            ["type",[await put("x.png","image/png")],20,"A2A_UNSUPPORTED_PART"],
            ["large",[v,next],8,"STORAGE_LIMIT"],
            ["size",[],1,"STORAGE_LIMIT"],
            ["json-size",[],3,"STORAGE_LIMIT"],
            ...["invalid","mixed","path","json-mixed"].map(key=>[key,[],20,"A2A_INVALID_RESPONSE"])
        ]){
            const task=await run(key,inputs,max);
            check(task.error?.code===code && task.artifacts.find().length===0,key);
            if(inputs.length)check(!task.events.find({filter:e=>e.type==="a2aSend"}).length,"not dispatched");
        }
    "#).await;
    server.stop().await?;
    result?;
    assert_eq!(
        *sent.lock().unwrap(),
        [
            "check",
            "yes",
            "direct",
            "json",
            "status",
            "size",
            "json-size",
            "invalid",
            "mixed",
            "path",
            "json-mixed"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a2a_stream_recovers_by_id_and_replaces_partial_artifacts() -> Result<()> {
    use http::{
        Router, Server,
        http::{HeaderMap, header},
        routing::{get, post},
    };
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    let card = get(|h: HeaderMap| async move {
        let host = h["host"].to_str().unwrap();
        json!({"capabilities":{"streaming":true},"supportedInterfaces":[{"url":format!("http://{host}/rpc"),
            "protocolVersion":"1.0","protocolBinding":"JSONRPC","tenant":"test"}]}).to_string()
    });
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    let rpc = post(move |body: String| async move {
        let r: Value = serde_json::from_str(&body).unwrap();
        let method = r["method"].as_str().unwrap();
        let p = &r["params"];
        assert_eq!(p["tenant"], "test");
        let key = match method {
            "SendStreamingMessage" => p["message"]["parts"][0]["text"].as_str().unwrap(),
            "GetTask" | "SubscribeToTask" => p["id"].as_str().unwrap(),
            _ => panic!("unexpected RPC {method}"),
        };
        let mut log = log.lock().unwrap();
        log.push(format!("{method}:{key}"));
        let response = |result: Value| json!({"jsonrpc":"2.0","id":r["id"],"result":result});
        let mut task = json!({"id":key,"contextId":"ctx","status":{"state":"TASK_STATE_WORKING"}});
        if method == "GetTask" {
            if key == "partial"
                || key == "fallback" && log.iter().any(|m| m == "SubscribeToTask:fallback")
            {
                task["status"]["state"] = json!("TASK_STATE_COMPLETED");
                task["artifacts"] = json!([{"artifactId":"a","parts":[{"text":"polled"}]}]);
            }
            return (
                [(header::CONTENT_TYPE, "application/json")],
                response(task).to_string(),
            );
        }
        let frame = |data: Value| format!(": keep alive\r\ndata: {}\r\n\r\n", response(data));
        let part = |s: &str, append: bool| {
            frame(json!({"artifactUpdate":{"taskId":key,"contextId":"ctx",
             "artifact":{"artifactId":"a","parts":[{"text":s}]},"append":append,"lastChunk":append}}))
        };
        let mut body = frame(json!({"task":task}));
        match (method, key) {
            (_, "direct") => {
                body = frame(
                    json!({"message":{"messageId":"m","role":"ROLE_AGENT","parts":[{"text":"hello"}]}}),
                )
            }
            (_, "blind") => body.clear(),
            (_, "foreign") => {
                body += &frame(
                    json!({"statusUpdate":{"taskId":"other","contextId":"ctx","status":{"state":"TASK_STATE_CANCELED"}}}),
                )
            }
            ("SendStreamingMessage", "binary") => {
                for (raw, append) in [("AA==", false), ("/yo=", true)] {
                    body += &frame(json!({"artifactUpdate":{"taskId":key,"contextId":"ctx",
                        "artifact":{"artifactId":"binary","parts":[{"raw":raw}]},"append":append,"lastChunk":append}}));
                }
                body += &frame(
                    json!({"statusUpdate":{"taskId":key,"contextId":"ctx","status":{"state":"TASK_STATE_COMPLETED"}}}),
                );
            }
            ("SendStreamingMessage", "partial") => {
                body += &part("truncated", false);
                body += &frame(
                    json!({"statusUpdate":{"taskId":key,"contextId":"ctx","status":{"state":"TASK_STATE_COMPLETED"}}}),
                );
            }
            ("SendStreamingMessage", _) => body += &part("discard", false),
            ("SubscribeToTask", "fallback") => {}
            ("SubscribeToTask", "recover") => {
                body += &part("replace", false);
                body += &part("Привет", false);
                body += &part("!", true);
                body += &frame(
                    json!({"statusUpdate":{"taskId":key,"contextId":"ctx","status":{"state":"TASK_STATE_COMPLETED"}}}),
                );
            }
            _ => panic!("unexpected subscription"),
        }
        (
            [(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")],
            body,
        )
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/card", card).route("/rpc", rpc),
        Default::default(),
    )
    .await?;
    let result=run_with(&remote_source(server.local_addr()),r#"
        const launch=key=>a.tasks.create(Task.builder().setMessage(key).build()).delegate(b);
        for(const [key,expected] of [["recover","Привет!"],["fallback","polled"],["partial","polled"],["direct","hello"]]){
            const t=launch(key);
            await t.wait();
            check(t.status==="completed" && t.result.message.content===expected && t.usage.steps===1,key);
            check(t.events.find({filter:e=>e.type==="a2aStatus"}).length===(key==="direct"?0:1),"duplicate status");
            if(key!=="direct")check(t.artifacts.find().length===1 && await t.artifacts.get("a").text()===expected,"partial or duplicate artifact");
        }
        const binary=launch("binary");
        await binary.wait();
        check((await binary.artifacts.get("binary").read()).join(",")==="0,255,42","padded chunks");
        const blind=launch("blind");
        await blind.wait();
        check(blind.status==="failed" && !blind.remoteId,"failed before ID");
        const foreign=launch("foreign");
        await foreign.wait();
        check(foreign.error.code==="A2A_INVALID_RESPONSE","unexpected task");
    "#).await;
    server.stop().await?;
    result?;
    assert_eq!(
        *requests.lock().unwrap(),
        [
            "SendStreamingMessage:recover",
            "GetTask:recover",
            "SubscribeToTask:recover",
            "SendStreamingMessage:fallback",
            "GetTask:fallback",
            "SubscribeToTask:fallback",
            "GetTask:fallback",
            "SendStreamingMessage:partial",
            "GetTask:partial",
            "SendStreamingMessage:direct",
            "SendStreamingMessage:binary",
            "SendStreamingMessage:blind",
            "SendStreamingMessage:foreign"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn artifact_versions_share_context_and_keep_immutable_sources() -> Result<()> {
    let source = publishing()
        .replace("actions=[\"write\"]", "actions=[\"write\",\"read\"]")
        .replace(
            "capabilities=[\"agent\",\"volume\"]",
            "capabilities=[\"agent\",\"volume\",\"image\",\"tensor\",\"bytes\"]",
        );
    run_with(&source,r#"
        const ctx=a.contexts.create(Context.builder().build());
        const meta={store:{id:42}}, data={n:1};
        const builder=Artifact.builder().setName("report").setData(data).setMetadata(meta);
        const request=builder.build();
        builder.setName("other").setData("other");
        data.n=2; meta.store.id=0;
        const v0=await ctx.artifacts.create(request);
        check(v0 instanceof Artifact && v0.taskId===undefined && v0.version===0 &&
            v0.contextId===ctx.id && v0.name==="report" && v0.mimeType==="application/json","context");
        check((await v0.json()).n===1 && v0.metadata.store.id===42 && Object.isFrozen(v0.metadata.store),"snapshot");
        const t=ctx.tasks.create(Task.builder().setMessage("Hello").build());
        const v1=await t.artifacts.create(request);
        const v2=await v1.update({n:3});
        check(v1.version===1 && v1.taskId===t.id && v2.version===2 && (await v2.json()).n===3 &&
            v2.metadata.store.id===42 && (await v1.json()).n===1,"update");
        const v3=await v1.restore();
        check(v3.version===3 && v3.id!==v1.id && v3.checksum===v1.checksum && (await v3.json()).n===1,"restore");
        expect(ReferenceError,()=>t.artifacts.get("report",{version:0}));
        check(ctx.artifacts.get("report").id===v3.id && ctx.artifacts.find().length===4 &&
            t.artifacts.find().length===3,"shared version index");
        check(v0.previous()===undefined && v1.previous().id===v0.id && v1.next().id===v2.id &&
            v0.latest().id===v3.id && v3.next()===undefined &&
            v2.versions.find({filter:v=>v.taskId===t.id}).length===3,"version navigation");
        const events=t.events.find({filter:e=>e.type==="artifact"});
        check(events.map(e=>e.data.action).join()==="created,created,restored" &&
            events[2].data.id===v3.id && events.every(e=>e.data.metadata===undefined && e.data.content===undefined && e.data.data===undefined),"journal");
        await t.cancel();
        try {await v3.update("closed");throw Error("late update");} catch(e){if(e.code!=="TASK_CLOSED")throw e;}
        check((await v3.json()).n===1 && t.artifacts.find().length===3,"closed task");
        const versions=await Promise.all([v0.update({n:7}),v0.update({n:8})]);
        check(versions.map(v=>v.version).sort().join()==="4,5" && t.artifacts.find().length===3,"concurrent writes");
        const file=Volume.get("signal").get("source");
        await file.write(new Uint8Array([65,66]));
        const snap=await ctx.artifacts.create(Artifact.builder().setName("input").setFile(file).setMimeType("text/plain").build());
        await file.write(new Uint8Array([67]));
        check(await snap.text()==="AB" && snap.mimeType==="text/plain","file snapshot");
        const raw=new Uint8Array([1,2,3]);
        const bin=Artifact.builder().setName("raw").setData(raw).build();
        raw[1]=0;
        const bytes=await ctx.artifacts.create(bin);
        check((await bytes.read())[1]===2 && bytes.mimeType==="application/octet-stream","binary snapshot");
        const frame=Image.fromTensor(Tensor.fromTypedArray(new Uint8Array([5,6,7]),[1,1,1,3]),{layout:"NHWC"});
        const photo=await ctx.artifacts.create(Artifact.builder().setName("pic").setData(frame).build());
        check(photo.mimeType==="image/jpeg" && (await photo.image()).width===1,"JPEG");
        expect(TypeError,()=>Artifact.builder().setName("bad").setData("a").setFile(file).build());
        expect(TypeError,()=>Artifact.builder().setData("a").build());
        expect(TypeError,()=>Artifact.builder().setName("x").build());
        expect(TypeError,()=>ctx.artifacts.create({name:"x",data:"oops"}));
    "#).await
}

#[tokio::test]
async fn artifact_write_access_and_storage_limits() -> Result<()> {
    run(r#"
        const ctx=a.contexts.create(Context.builder().build());
        const t=ctx.tasks.create(Task.builder().setMessage("Hi").build());
        const request=Artifact.builder().setName("private").setData("X").build();
        expect(AccessDeniedError,()=>t.artifacts.create(request));
        expect(AccessDeniedError,()=>ctx.artifacts.create(request));
        expect(AccessDeniedError,()=>Artifact.builder().setFile(Volume.get("signal").get("source")));
        check(!ctx.artifacts.find().length && !t.artifacts.find().length,"denied");
    "#).await?;
    let limited = publishing().replace(
        "[agent.context]",
        "[agent.limits]\nmax_storage_size='4B'\nmax_artifact_size='3B'\n[agent.context]",
    );
    run_with(&limited,r#"
        const ctx=a.contexts.create(Context.builder().build());
        const first=await ctx.artifacts.create(Artifact.builder().setName("log").setData("A").build());
        try {await first.update("long");throw Error("oversize");}catch(e){if(e.code!=="STORAGE_LIMIT")throw e;}
        const next=await first.update("BCD");
        try {await first.restore();throw Error("quota");}catch(e){if(e.code!=="STORAGE_LIMIT")throw e;}
        check(next.version===1 && ctx.artifacts.find().length===2 &&
            await first.text()==="A" && await ctx.artifacts.get("log").text()==="BCD","rollback");
    "#).await
}

fn retention(options: &str) -> String {
    publishing()
        .replace("\"emit\",\"manage\"", "\"emit\",\"manage\",\"delete\"")
        .replace(
            "[agent.context]",
            &format!("[agent.artifacts]\n{options}\n[agent.context]"),
        )
}

#[tokio::test]
async fn artifact_inputs_are_checked_at_registration_and_released_on_cancel() -> Result<()> {
    let source = remote_source("127.0.0.1:1".parse()?)
        .replace("\"emit\",\"send\"", "\"emit\",\"delete\",\"send\"");
    run_with(&source,r#"
        const publish=()=>a.contexts.create(Context.builder().build()).artifacts.create(
            Artifact.builder().setName("x").setData("private").build());
        const v=await publish(), other=await publish();
        const builder=Task.builder().setMessage("inspect");
        for (const bad of [v,[{id:v.id}],[v,v],[v,other]]) {
            expect(TypeError,()=>builder.setArtifacts(bad));
        }
        const request=builder.setArtifacts([v]).build();
        builder.setArtifacts([]);
        const fails=(code,fn)=>{
            try{fn();throw Error("expected "+code);}catch(e){if(e.code!==code)throw e;}
        };
        fails("ARTIFACT_REMOTE_UNSUPPORTED",()=>b.tasks.create(request));
        const first=a.tasks.create(request), second=a.tasks.create(request);
        fails("ARTIFACT_REMOTE_UNSUPPORTED",()=>first.delegate(b));
        check(first.status==="created" && !first.artifacts.find().length && !b.tasks.find().length,"local only");
        await first.cancel();
        try{await v.delete();throw Error("deleted input");}catch(e){if(e.code!=="ARTIFACT_IN_USE")throw e;}
        const empty=a.tasks.create(builder.build());
        await second.cancel();
        await v.delete();
        const count=a.tasks.find().length;
        fails("ARTIFACT_DELETED",()=>a.tasks.create(request));
        fails("ARTIFACT_DELETED",()=>builder.setArtifacts([v]));
        check(count===a.tasks.find().length,"no partial registration");
        await empty.cancel();
    "#).await
}

#[tokio::test]
async fn artifact_removal_checks_access_protects_tasks_and_reclaims_quota() -> Result<()> {
    run_with(
        &publishing().replace("\"emit\",\"manage\"", "\"emit\""),
        r#"
        const ctx=a.contexts.create(Context.builder().build());
        const v=await ctx.artifacts.create(Artifact.builder().setName("one").setData("1").build());
        expect(AccessDeniedError,()=>v.pin());
        expect(AccessDeniedError,()=>v.delete());
        expect(AccessDeniedError,()=>ctx.artifacts.clear());
        check(await v.text()==="1","denied deletion");
    "#,
    )
    .await?;
    let dir = tempfile::tempdir()?;
    let source = format!(
        "{}\n[[volume]]\nid='data'\npath='{}'\n",
        retention("volume='data'\n[agent.limits]\nmax_storage_size='4B'"),
        dir.path().display()
    );
    run_with(&source,r#"
        const ctx=a.contexts.create(Context.builder().build());
        const draft=(name,data)=>Artifact.builder().setName(name).setData(data).build();
        const first=await ctx.artifacts.create(draft("a","A"));
        const second=await first.update("B");
        const t=ctx.tasks.create(Task.builder().setMessage("Hi").build());
        const live=await t.artifacts.create(draft("a","C"));
        const peer=t.artifacts.get("a");
        live.pin();peer.pin();
        check(peer.pinned,"pin visible on another handle");
        peer.unpin();
        check(!live.pinned && t.events.find({filter:e=>e.type==="artifact"}).map(e=>e.data.action).join()==="created,pinned,unpinned","pin events");
        for (const erase of [()=>live.delete(),()=>ctx.artifacts.delete("a"),()=>ctx.artifacts.clear()]){
            try{await erase();throw Error("deleted active");}catch(e){if(e.code!=="ARTIFACT_IN_USE")throw e;}
        }
        check(ctx.artifacts.find().length===3 && await first.text()==="A","preflight");
        await second.delete();
        check(first.next().id===live.id && live.previous().id===first.id,"skip deleted");
        try{await second.text();throw Error("stale handle");}catch(e){if(e.code!=="ARTIFACT_DELETED")throw e;}
        await t.cancel();
        const last=t.events.find().at(-1).id;
        await live.delete();
        check(!t.artifacts.find().length && t.events.find().at(-1).id===last,"terminal journal");
        const third=await first.update("D");
        check(third.version===3,"removed latest");
        const other=await ctx.artifacts.create(draft("b","E"));
        first.pin();
        await ctx.artifacts.delete("a");
        check(ctx.artifacts.find().length===1 && await other.text()==="E","delete by name");
        await ctx.artifacts.clear();
        const fresh=await ctx.artifacts.create(draft("a","ABCD"));
        check(fresh.version===4 && await fresh.text()==="ABCD","reclaim quota without recycling number");
        await fresh.delete();
    "#).await?;
    assert_eq!(std::fs::read_dir(dir.path().join("artifacts"))?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn artifact_retention_counts_across_contexts_and_preserves_pins() -> Result<()> {
    run_with(&retention("max_versions=2\nmax_count=3"),r#"
        const ctx=()=>a.contexts.create(Context.builder().build());
        const one=ctx(),two=ctx();
        const add=(c,name)=>c.artifacts.create(Artifact.builder().setName(name).setData("X").build());
        const pinned=await add(one,"x");
        pinned.pin();
        const old=await add(one,"x");
        const current=await add(one,"x");
        const latest=await add(one,"x");
        check(one.artifacts.find().map(v=>v.version).join()==="0,2,3" && current.previous().id===pinned.id,"keep pin, remove oldest");
        expect(ReferenceError,()=>one.artifacts.get("x",{version:old.version}));
        pinned.unpin();
        await add(two,"x");
        check(one.artifacts.find().length===2 && two.artifacts.get("x").version===0,"per context");
        await add(two,"y");
        check(one.artifacts.find().length===1 && one.artifacts.get("x").id===latest.id &&
            two.artifacts.find().length===2,"agent limit");
    "#).await
}

#[tokio::test]
async fn artifact_ttl_runs_when_idle_and_rechecks_after_unpin_and_task_exit() -> Result<()> {
    run_with(&retention("ttl='100ms'"),r#"
        const ctx=a.contexts.create(Context.builder().build());
        const req=Artifact.builder().setName("x").setData("snapshot").build();
        const pinned=await ctx.artifacts.create(req);
        pinned.pin();
        const input=await ctx.artifacts.create(req);
        const t=ctx.tasks.create(Task.builder().setMessage("active").setArtifacts([input]).build());
        await ctx.artifacts.create(req);
        const active=await t.artifacts.create(req);
        const wait=a.tasks.create(Task.builder().setMessage("timer").build());
        async function waitCount(n){
            for(let i=0;i<35 && ctx.artifacts.find().length!==n;i++){
                try{await wait.wait({timeout:50});}catch(e){if(e.code!=="TASK_WAIT_TIMEOUT")throw e;}
            }
            check(ctx.artifacts.find().length===n,"idle cleanup "+n);
        }
        await waitCount(3);
        check(await pinned.text()==="snapshot" && await active.text()==="snapshot" &&
            await input.text()==="snapshot","protected");
        await t.cancel();
        pinned.unpin();
        await waitCount(0);
        await wait.cancel();
    "#).await
}

fn persistent_artifacts(dir: &std::path::Path) -> String {
    format!(
        "{}\n[[volume]]\nid='data'\npath='{}'\n",
        retention("volume='data'\npersist=true\n[agent.limits]\nmax_storage_size='4B'"),
        dir.display()
    )
}

#[tokio::test]
async fn artifact_index_recovers_versions_access_quota_and_counters() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = persistent_artifacts(dir.path());
    run_with(&source, r#"
        const ctx=a.contexts.create(Context.builder().setConcurrency("reject").build());
        const first=await ctx.artifacts.create(Artifact.builder().setName("x").setData("A").setMetadata({ref:7}).build());
        const t=ctx.tasks.create(Task.builder().setMessage("Hi").build());
        await t.artifacts.create(Artifact.builder().setName("x").setData("BC").setMetadata({task:t.id,ctx:ctx.id,prev:first.id}).build());
        await t.cancel();
        first.pin();
    "#).await?;
    run_with(
        &source.replace("id=\"app\"", "id=\"different\""),
        r#"
        check(!a.contexts.find().length,"different group");
    "#,
    )
    .await?;
    run_with(&source.replace("min=1\nmax=1","min=1\nmax=2"),r#"
        check(!a.contexts.find().length,"scaled group");
        const ctx=a.contexts.create(Context.builder().build());
        try {await ctx.artifacts.create(Artifact.builder().setName("x").setData("X").build());
             throw Error("ambiguous owner");}catch(e){if(e.code!=="ARTIFACT_INITIATOR_UNSUPPORTED")throw e;}
    "#).await?;
    run_with(&source, r#"
        const [ctx]=a.contexts.find();
        const latest=ctx.artifacts.get("x"), first=latest.previous();
        check(ctx.id===latest.metadata.ctx && ctx.concurrency==="reject" && !ctx.tasks.find().length,"context only");
        check(latest.taskId===latest.metadata.task && await latest.text()==="BC" && latest.version===1,"task origin");
        check(first.id===latest.metadata.prev && first.pinned && first.metadata.ref===7 && await first.text()==="A","pinned");
        try{await latest.update("F");throw Error("closed origin");}catch(e){if(e.code!=="TASK_CLOSED")throw e;}
        try{await first.update("12");throw Error("quota");}catch(e){if(e.code!=="STORAGE_LIMIT")throw e;}
        first.unpin();
        await ctx.artifacts.clear();
    "#).await?;
    run_with(&source, r#"
        const [ctx]=a.contexts.find();
        check(!ctx.artifacts.find().length,"removed");
        const current=await ctx.artifacts.create(Artifact.builder().setName("x").setData("ABCD").build());
        check(current.version===2,"persistent counter");
    "#).await
}

#[tokio::test]
async fn artifact_index_rejects_missing_or_corrupt_data_before_start() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = persistent_artifacts(dir.path());
    run_with(
        &source,
        r#"
        const ctx=a.contexts.create(Context.builder().build());
        await ctx.artifacts.create(Artifact.builder().setName("report").setData("ABC").build());
    "#,
    )
    .await?;
    let root = std::fs::read_dir(dir.path().join("artifacts"))?
        .next()
        .unwrap()?
        .path();
    let index = root.join("index.json");
    let bytes = std::fs::read(&index)?;
    let data = std::fs::read_dir(&root)?
        .flatten()
        .map(|e| e.path())
        .find(|p| *p != index)
        .unwrap();
    let fails = async |label: &str| {
        let e = run_with(&source, "").await.unwrap_err();
        assert!(
            format!("{e:#}").contains("artifact index"),
            "{label}: {e:#}"
        );
    };
    std::fs::write(&index, b"{")?;
    fails("malformed").await;
    std::fs::remove_file(&index)?;
    fails("missing index").await;
    std::fs::write(&index, bytes)?;
    std::fs::write(&data, b"XYZ")?;
    fails("checksum").await;
    std::fs::remove_file(data)?;
    fails("missing content").await;
    // A previous process recorded deletion and unlinked the file before it stopped.
    let mut snapshot: serde_json::Value = serde_json::from_slice(&std::fs::read(&index)?)?;
    snapshot["contexts"][0][1]["versions"][0]["deleting"] = true.into();
    std::fs::write(&index, serde_json::to_vec(&snapshot)?)?;
    run_with(&source,r#"
        const [ctx]=a.contexts.find();
        check(!ctx.artifacts.find().length,"removed during shutdown");
        const next=await ctx.artifacts.create(Artifact.builder().setName("report").setData("ABCD").build());
        check(next.version===1,"counter after interrupted deletion");
    "#).await
}

#[tokio::test]
async fn large_tool_results_keep_originals_and_read_only_current_task_versions() -> Result<()> {
    use http::{Router, Server, routing::post};
    use serde_json::{Value, json};
    let route = post(|body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let messages = request["messages"].as_array().unwrap();
        let input = messages[1]["content"].as_str().unwrap();
        let tool = |id: &str, name: &str, args: Value| {
            json!({"id":id,"type":"function","function":{
                "name":name,"arguments":args.to_string()
            }})
        };
        let calls = |items: Vec<Value>| json!({"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":items}});
        let done = |msg: &str| json!({"finish_reason":"stop","message":{"role":"assistant","content":msg}});
        let choice = if messages.len() == 2 {
            calls(vec![tool("provider", "stock", json!({"sku":input}))])
        } else if messages.len() == 4 {
            let raw = messages[3]["content"].as_str().unwrap();
            let summary: Value = serde_json::from_str(raw).unwrap();
            assert_eq!(messages[3]["tool_call_id"], "provider");
            if input == "secret" {
                assert_eq!(summary["error"]["code"], "TOOL_RESULT_TOO_LARGE");
                done("redacted")
            } else {
                assert_eq!(summary["truncated"], true);
                assert!(raw.len() <= if input == "window" { 1200 } else { 128 });
                if input == "window" {
                    assert_eq!(request["tools"].as_array().unwrap().len(), 1);
                    done("fits")
                } else {
                    assert!(
                        request["tools"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|t| t["function"]["name"] == "artifact_read")
                    );
                    let arg = |offset: usize| json!({"artifact":summary["artifact"],"version":summary["version"],"offset":offset,"length":5});
                    calls(vec![
                        tool("p1", "artifact_read", arg(0)),
                        tool("p2", "artifact_read", arg(1)),
                        tool(
                            "p3",
                            "artifact_read",
                            json!({"artifact":"other","version":0}),
                        ),
                        tool("p4", "artifact_read", arg(5996)),
                    ])
                }
            }
        } else {
            assert_eq!(messages.len(), 9);
            let result = |i: usize| {
                serde_json::from_str::<Value>(messages[i]["content"].as_str().unwrap()).unwrap()
            };
            assert_eq!(result(5), json!({"text":"ЖЖ","nextOffset":4}));
            assert_eq!(result(6)["error"]["code"], "TOOL_INVALID_ARGUMENTS");
            assert_eq!(result(7)["error"]["code"], "ARTIFACT_NOT_FOUND");
            assert_eq!(result(8), json!({"text":"ЖЖ","nextOffset":null}));
            done("read")
        };
        json!({"choices":[choice]}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let source = publishing()
        .replace(
            "https://example.invalid",
            &format!("http://{}", server.local_addr()),
        )
        .replace(
            "module=\"app\"\nhandler=\"unused\"",
            "module='inventory'\nhandler='stock'",
        )
        .replace("tools=[\"stock\"]", "tools=['stock','artifact_read']")
        .replace(
            "[[role.model]]",
            "[[role.tool]]\nid='artifact_read'\nactions=['view','call']\n[[role.model]]",
        )
        .replace(
            "[agent.context]",
            "[agent.limits]\nmax_tool_result_size='10000B'\n[agent.context]\nmax_tokens=1800",
        )
        + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n";
    let inventory = Some(
        r#"export function stock({sku}) {
        if(sku==="window")return {lines:"long".repeat(2000)};
        return "Ж".repeat(3000);
    }"#,
    );
    let result=run_project(&source,r#"
        const ctx=a.contexts.create(Context.builder().build());
        await ctx.artifacts.create(Artifact.builder().setName("other").setData("private").build());
        const build=(message,limits)=>Task.builder().setMessage(message).setLimits(limits);
        expect(AccessDeniedError,()=>ctx.tasks.create(build("too high",{maxToolResultBytes:10001}).build()));
        const t=ctx.tasks.create(build("read",{maxToolResultBytes:128}).build());
        check(t.limits.maxToolResultBytes===128,"result limit");
        a.run(t);
        await t.wait();
        check(t.status==="completed" && t.result.message.content==="read" && t.usage.toolCalls===5,"full cycle");
        const [v]=t.artifacts.find();
        const results=t.events.find({filter:e=>e.type==="toolResult"});
        const first=results[0].data;
        check(t.artifacts.find().length===1 && first.result.artifact===v.name && first.result.version===v.version &&
            v.metadata.callId===first.callId && v.size===6000 && await v.text()==="Ж".repeat(3000),"original");
        check(first.result.preview.length && !JSON.stringify(first).includes("Ж".repeat(60)),"bounded");
        const window=a.run(a.tasks.create(build("window",{}).setTools(["stock"]).build()));
        await window.wait();
        check(window.result.message.content==="fits" && (await window.artifacts.find()[0].json()).lines.length===8000,"window");
        const limited=a.run(a.tasks.create(build("limited",{maxArtifactBytes:20,maxToolResultBytes:128}).build()));
        await limited.wait();
        check(limited.error.code==="STORAGE_LIMIT" && !limited.artifacts.find().length &&
            !limited.events.find({filter:e=>e.type==="toolResult" || e.type==="toolResultUnknown"}).length,"no false link");
    "#,inventory).await;
    result?;
    let secret = source.replace(
        "handler='stock'",
        "handler='stock'\nannotations={sensitive=true}",
    );
    let result=run_project(&secret,r#"
        const t=a.run(a.tasks.create(Task.builder().setMessage("secret").setLimits({maxToolResultBytes:128}).build()));
        await t.wait();
        const [event]=t.events.find({filter:e=>e.type==="toolResult"});
        check(t.result.message.content==="redacted" && !t.artifacts.find().length &&
            !("result" in event.data) && event.data.error.code==="TOOL_RESULT_TOO_LARGE","secret");
    "#,inventory).await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn artifact_tools_publish_page_and_delete_only_authorized_versions() -> Result<()> {
    use http::{Router, Server, routing::post};
    use serde_json::{Value, json};
    let route = post(|body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let last = request["messages"].as_array().unwrap().last().unwrap();
        let choice = if last["role"] == "tool" || last["content"] == "inspect" {
            let names: Vec<_> = request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["function"]["name"].clone())
                .collect();
            json!({"finish_reason":"stop","message":{"role":"assistant","content":json!(names).to_string()}})
        } else {
            let plan: Vec<(String, Value)> =
                serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
            let calls:Vec<_>=plan.into_iter().enumerate().map(|(i,(name,args))|
                json!({"id":format!("call{i}"),"type":"function","function":{"name":name,"arguments":args.to_string()}})
            ).collect();
            json!({"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":calls}})
        };
        json!({"choices":[choice]}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let ids = [
        "artifact_list",
        "artifact_info",
        "artifact_read",
        "artifact_create",
        "artifact_delete",
    ];
    let grants = ids
        .iter()
        .map(|id| format!("[[role.tool]]\nid='{id}'\nactions=['view','call']\n"))
        .collect::<String>();
    let source = retention("")
        .replace(
            "https://example.invalid",
            &format!("http://{}", server.local_addr()),
        )
        .replace("tools=[\"stock\"]", &format!("tools={}", json!(ids)))
        .replace("[[role.model]]", &format!("{grants}[[role.model]]"))
        .replace("\"manage\",\"delete\"", "\"manage\",\"delete\",\"approve\"")
        .replace(
            "[agent.context]",
            r#"[[agent.access.agent]]
id="a"
actions=["view","emit","delete"]
[agent.approval]
destructive=true
[agent.context]"#,
        );
    run_with(&source,r#"
        const ctx=a.contexts.create(Context.builder().build());
        const start=(c,plan,bytes=2048)=>a.run(c.tasks.create(Task.builder()
            .setMessage(JSON.stringify(plan)).setLimits({maxToolResultBytes:bytes}).build()));
        const results=t=>t.events.find({filter:e=>e.type==="toolResult"}).map(e=>e.data.result);
        const point=version=>({artifact:"x",version});
        const create=data=>["artifact_create",{artifact:"x",data}];
        const draft=Artifact.builder().setName("x").setData("private").build();
        const privateVersion=await ctx.artifacts.create(draft);
        const t=start(ctx,[create("Файл"),create({n:12}),["artifact_list",{limit:1}],
            ["artifact_list",{offset:1,artifact:"x"}],["artifact_info",point(2)],
            ["artifact_read",point(1)],["artifact_info",point(0)],["artifact_create",{artifact:" ",data:"bad"}]]);
        await t.wait();
        check(t.status==="completed" && t.usage.toolCalls===8 && t.artifacts.find().length===2,"creation");
        const [one,two,page,next,info,read,hidden,bad]=results(t);
        const v=t.artifacts.get("x");
        check(one.version===1 && two.version===2 && two.id===v.id && (await v.json()).n===12,"immutable");
        check(page.items.length===1 && page.items[0].version===1 && page.nextOffset===1 &&
            next.items.length===1 && next.items[0].version===2 && next.nextOffset===null,"paging");
        check(info.id===v.id && info.checksum===v.checksum && info.mimeType==="application/json" &&
            info.metadata.callId===v.metadata.callId && info.size===8 && read.text==="Файл","metadata");
        check(hidden.error.code==="ARTIFACT_NOT_FOUND" && bad.error.code==="TOOL_INVALID_ARGUMENTS","invalid");
        const small=start(ctx,[create("a"),create("b"),create("c"),["artifact_list",{}],["artifact_info",point(3)]],128);
        await small.wait();
        const limited=results(small);
        check(limited[3].items.length && limited[3].nextOffset===limited[3].items.length &&
            limited[4].error.code==="TOOL_RESULT_TOO_LARGE" && small.artifacts.find().length===3,"budget");
        const remove=async(c,id,allow=true)=>{
            const job=start(c,[["artifact_delete",{id}]]);
            await job.wait();
            const [q]=job.approvals.find();
            check(job.status==="approvalRequired" && q.arguments.id===id,"approval");
            if(allow)await q.approve();else await q.reject("keep");
            await job.wait();
            return results(job)[0];
        };
        const other=a.contexts.create(Context.builder().build());
        check((await remove(other,v.id)).error.code==="ARTIFACT_NOT_FOUND","foreign context");
        const open=ctx.tasks.create(Task.builder().setMessage("open").build());
        const live=await open.artifacts.create(draft);
        check((await remove(ctx,live.id)).error.code==="ARTIFACT_IN_USE" && await live.text()==="private","busy");
        await open.cancel();
        check((await remove(ctx,v.id,false)).error.code==="TOOL_ACCESS_DENIED" && (await v.json()).n===12,"rejected");
        check((await remove(ctx,v.id)).deleted && t.artifacts.get("x").id===one.id &&
            await privateVersion.text()==="private","only selected version deleted");
    "#).await?;
    let inspect = r#"
        const t=a.run(a.tasks.create(Task.builder().setMessage("inspect").build()));
        await t.wait();
        check(JSON.parse(t.result.message.content).join()==="artifact_list,artifact_info,artifact_read","no mutation rights");
    "#;
    run_with(
        &source.replace("actions=[\"view\",\"emit\",\"delete\"]", "actions=['view']"),
        inspect,
    )
    .await?;
    run_with(
        &source.replace("\"emit\",\"manage\",\"delete\",\"approve\"", "\"manage\""),
        inspect,
    )
    .await?;
    let delegated = source
        .replace("\"manage\",\"delete\"", "\"manage\",\"delegate\",\"delete\"")
        .replace("actions=[\"view\"]", "actions=['view','run']")
        .replace("[agent.context]", "[[agent.agents]]\nid='b'\n[[agent.access.agent]]\nid='b'\nactions=['delegate']\n[agent.context]")
        .replace("[[module]]", &format!("tools={}\n[[agent.access.agent]]\nid='a'\nactions=['view','emit','delete']\n[[module]]",json!(ids)));
    run_with(&delegated,r#"
        const t=a.tasks.create(Task.builder().setMessage("inspect").build()).delegate(b);
        await t.wait();
        const names=JSON.parse(t.result.message.content);
        check(names.includes("artifact_create") && !names.includes("artifact_delete"),"owner-only delete");

        const ctx=a.contexts.create(Context.builder().build());
        const v=await ctx.artifacts.create(Artifact.builder().setName("x").setData("selected").build());
        await v.update("private");
        const root=ctx.tasks.create(Task.builder().setMessage("parent").build());
        const input={artifact:"x",version:0,input:true};
        const plan=[["artifact_create",{artifact:"x",data:"output"}],["artifact_list",{limit:1}],
            ["artifact_list",{offset:1}],["artifact_read",input],["artifact_info",input],
            ["artifact_read",{artifact:"x",version:0}],["artifact_read",{...input,version:1}]];
        const child=root.subtasks.create(Task.builder().setMessage(JSON.stringify(plan)).setArtifacts([v]).build());
        child.delegate(b);
        await child.wait();
        const [own,first,last,read,info,output,hidden]=child.events.find({filter:e=>e.type==="toolResult"}).map(e=>e.data.result);
        check(child.status==="completed" && first.items[0].input && first.nextOffset===1 &&
            last.items.length===1 && !last.items[0].input && last.nextOffset===null,"input paging");
        check(read.text==="selected" && info.id===v.id && output.text==="output" &&
            hidden.error.code==="ARTIFACT_NOT_FOUND","only explicit reference");
        check(child.artifacts.find().length===1 && child.artifacts.get("x").id===own.id,"output only");
        await v.delete();
        await root.cancel();
    "#).await?;
    let result = check_tool_artifacts(&delegated).await;
    server.stop().await?;
    result
}

async fn check_tool_artifacts(source: &str) -> Result<()> {
    let source = source
        .replace(
            "tools=[\"artifact_list\"",
            "tools=[\"inspect_bytes\",\"artifact_list\"",
        )
        .replace(
            "module=\"app\"\nhandler=\"unused\"",
            "module='inventory'\nhandler='inspect'\ncontext=['read_artifact']",
        )
        .replace("id=\"stock\"", "id=\"inspect_bytes\"")
        .replace("[[role]]", "[tool.annotations]\nread_only=true\n[[role]]")
        + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n";
    let handler = Some(
        r#"
        export async function inspect(selector, ctx) {
            if (!ctx?.readArtifact) return "absent";
            if (!Object.isFrozen(ctx) || ctx.taskId || ctx.emit) throw Error("unexpected context");
            try {
                const bytes=await ctx.readArtifact(selector);
                return bytes instanceof Uint8Array ? Array.from(bytes) : "wrong type";
            } catch(e) { return e.code; }
        }
    "#,
    );
    let code = r#"
        const ctx=a.contexts.create(Context.builder().build());
        const item=await ctx.artifacts.create(Artifact.builder().setName("x").setData(new Uint8Array([0,255,42])).build());
        await item.update("private");
        const selected={artifact:"x",version:0,input:true};
        const read=args=>["inspect_bytes",args];
        const run=async (calls,limits={})=>{
            const t=a.tasks.create(Task.builder().setMessage(JSON.stringify(calls))
                .setArtifacts([item]).setLimits(limits).build()).delegate(b);
            await t.wait();
            check(t.status==="completed","task completed");
            return t.events.find({filter:e=>e.type==="toolResult"}).map(e=>e.data.result);
        };
    "#;
    run_project(&source,&format!("{}{}",code,r#"
        const [bytes,hidden,invalid,missing,created,own]=await run([
            read(selected),read({...selected,version:1}),read({...selected,taskId:"other"}),
            read({...selected,input:false}),["artifact_create",{artifact:"x",data:"A"}],read({...selected,input:false})
        ]);
        check(bytes.join()==="0,255,42" && own.join()==="65","exact input and output");
        check(hidden==="ARTIFACT_NOT_FOUND" && missing==="ARTIFACT_NOT_FOUND" &&
            invalid==="TOOL_INVALID_ARGUMENTS","isolated selection");
        check((await run([read(selected)],{maxArtifactBytes:2}))[0]==="ARTIFACT_TOO_LARGE","task limit");
    "#),handler).await?;
    let live = source
        .replace(
            r#"capabilities=["agent","volume"]"#,
            r#"capabilities=["agent","volume","channel"]"#,
        )
        .replace(
            "module='inventory'\nhandler='inspect'",
            "instance='cache'\nhandler='inspect'",
        )
        .replace(
            "context=['read_artifact']",
            "context=['read_artifact','task_id','call_id','emit']",
        )
        + r#"
        [[instance.access.channel]]
        id="ready"
        actions=["recv"]
        [[channel]]
        id="ready"
        capacity=0
        publish=true
        [[instance]]
        id="cache"
        module="inventory"
        [[instance.access.channel]]
        id="ready"
        actions=["send"]
        [[instance.access.agent]]
        id='a'
        actions=['view','emit']
    "#;
    let live_code = format!("await Channel.get('ready').recv();\n{code}");
    let live_handler = Some(
        r#"
        let prev;
        export async function inspect(selector, ctx) {
            if (prev) {
                try { await prev.readArtifact(selector); throw Error("old context is live"); }
                catch(e) { if(e.code!=="TOOL_CANCELLED") throw e; }
                try { prev.emit("progress",{}); throw Error("old publisher is live"); }
                catch(e) { if(e.code!=="TOOL_CANCELLED") throw e; }
            }
            prev=ctx;
            try {
                const bytes=await ctx.readArtifact(selector);
                ctx.emit("progress",{length:bytes.length});
                return {id:ctx.taskId,call:ctx.callId,first:bytes[0]};
            } catch(e) { return e.code; }
        }
        await Channel.get("ready").send(Message.builder().build());
        await new Promise(()=>{});
    "#,
    );
    run_project(
        &live,
        &format!(
            "{}{}",
            live_code,
            r#"
        const [one,two]=await run([read(selected),read(selected)]);
        const t=a.tasks.get(one.id);
        const ids=t.events.find({filter:e=>e.type==="progress"}).map(e=>e.data.callId);
        check(one.first===0 && two.first===0 && one.id===two.id && one.call!==two.call &&
            ids.join()===[one.call,two.call].join(),"live handler task context");
    "#
        ),
        live_handler,
    )
    .await?;
    run_project(
        &live.replace("actions=['view','emit']", "actions=['emit']"),
        &format!(
            "{}{}",
            live_code,
            r#"
        check((await run([read(selected)]))[0]==="ACCESS_DENIED","live owner needs view");
    "#
        ),
        live_handler,
    )
    .await?;
    for (config, expected) in [
        (source.replace("context=['read_artifact']", ""), "absent"),
        (
            source.replace("actions=['view','emit','delete']", "actions=['emit']"),
            "ACCESS_DENIED",
        ),
    ] {
        run_project(
            &config,
            &format!(
                r#"{code}
            check((await run([read(selected)]))[0]==="{expected}","{expected}");
        "#
            ),
            handler,
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn recovery_rolls_back_failed_registration_and_never_replays_an_interrupted_call()
-> Result<()> {
    use std::fs;
    let server = stock_server().await?;
    let dir = tempfile::tempdir()?;
    let source = publishing()
        .replace(
            "https://example.invalid",
            &format!("http://{}", server.local_addr()),
        )
        .replace(
            "[agent.context]",
            r#"[agent.recovery]
volume="journal"
[[agent.access.agent]]
id="a"
actions=["emit"]
[agent.context]"#,
        )
        .replace(
            "module=\"app\"\nhandler=\"unused\"",
            r#"module="inventory"
handler="checkStock"
context=["call_id","emit"]"#,
        )
        + &format!(
            "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n[[volume]]\nid='journal'\npath='{}'\n",
            dir.path().display()
        );
    let inventory = r#"
        export async function checkStock({sku},ctx) {
            ctx.emit("entered",{id:ctx.callId});
            if(sku==="pending") await new Promise(()=>{});
            return "done";
        }
    "#;
    let volume = volume::Volume::open(dir.path(), false)?;
    let run = r#"
        const t=a.run(a.tasks.create(Task.builder().setMessage("normal").build()));
        await t.wait();
    "#;
    fs::write(dir.path().join("recovery"), "blocked")?;
    run_project(&source,r#"
        const request=Task.builder().setMessage("normal").build();
        function blocked(tasks){
            try {tasks.create(request);throw Error("accepted without journal");}
            catch(e){if(e.code!=="RECOVERY_WRITE_FAILED")throw e;}
        }
        blocked(a.tasks);
        check(!a.tasks.find().length && !a.contexts.find().length,"rollback registration");
        const ctx=a.contexts.create(Context.builder().build());
        blocked(ctx.tasks);
        check(!ctx.tasks.find().length && a.contexts.get(ctx.id).id===ctx.id,"keep explicit context");
    "#,Some(inventory)).await?;
    fs::remove_file(dir.path().join("recovery"))?;
    run_project(
        &source,
        &format!(
            r#"{run}
        check(t.result.message.content==="done","known outcome");
    "#
        ),
        Some(inventory),
    )
    .await?;
    let saved = volume.list()?;
    assert_eq!(saved.len(), 1);
    run_project(
        &source,
        r#"
        const [t]=a.tasks.find();
        check(t.status==="completed" && t.result.message.content==="done","restored final");
    "#,
        Some(inventory),
    )
    .await?;
    volume.remove_file(&saved[0])?;
    let sensitive = source.replace(
        "handler=\"checkStock\"",
        "handler=\"checkStock\"\nannotations={sensitive=true}",
    );
    run_project(
        &sensitive,
        r#"
        const t=a.run(a.tasks.create(Task.builder().setMessage("protected").build()));
        await t.wait();
        check(t.result.message.content==="received","redacted tool");
    "#,
        Some("export function checkStock(){return 'private-result';}"),
    )
    .await?;
    let path = volume.list()?.pop().unwrap();
    let data = String::from_utf8(volume.read(&path)?)?;
    assert!(!data.contains("private-arg") && !data.contains("private-result"));
    volume.remove_file(&path)?;

    let project = tempfile::tempdir()?;
    fs::write(project.path().join("inventory.js"), inventory)?;
    fs::write(
        project.path().join("main.js"),
        r#"
        const a=Agent.get("a");
        let nested = "leaf";
        for(let i=0;i<126;i++) nested=[nested];
        const t=a.run(a.tasks.create(Task.builder().setMessage("pending").setMetadata({nested}).build()));
        for await(const e of t.events.subscribe()) {
            if(e.type==="entered") {
                await Volume.get("signal").get(e.data.callId).write(new Uint8Array([1]));
                break;
            }
        }
        await t.wait();
    "#,
    )?;
    let config = toml::from_str::<ConfigFile>(&source)?.resolve(project.path())?;
    let (_tx, stop) = watch::channel(false);
    let signal = volume::Volume::open(project.path(), false)?;
    // Drop the runtime after the handler has started, without a shutdown signal or result.
    let call_id = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut runtime = Box::pin(Builder::new(config).run(stop));
        loop {
            tokio::select! {
                result=&mut runtime => {result?; anyhow::bail!("runtime exited before dispatch")},
                ()=tokio::task::yield_now()=> {
                    if let Some(id)=signal.list()?.into_iter().find(|p|p.starts_with("call-")) {
                        return Ok::<_,anyhow::Error>(id);
                    }
                }
            }
        }
    })
    .await??;
    server.stop().await?;
    let files = volume.list()?;
    assert_eq!(files.len(), 1);
    let path = &files[0];
    let task_id = path
        .rsplit('/')
        .next()
        .unwrap()
        .strip_suffix(".json")
        .unwrap();
    let check = format!(
        r#"
        check(a.tasks.find().length===1 && !a.stats.running && !a.stats.queued,"idle");
        const t=a.tasks.get("{task_id}"), events=t.events.find();
        check(t.status==="failed" && t.error.code==="UNKNOWN_TOOL_RESULT","failure");
        let nested=t.metadata.nested;
        for(let i=0;i<126;i++) nested=nested[0];
        check(nested==="leaf","metadata");
        const unknown=events.filter(e=>e.type==="toolResultUnknown");
        check(unknown.length===1 && unknown[0].data.callId==="{call_id}" &&
              unknown[0].data.toolCallId==="provider" && !events.some(e=>e.type==="toolResult"),"identity");
        check(t.usage.toolCalls===1 && t.usage.steps===1 && events.at(-1).data.status==="failed","journal");
    "#
    );
    run_project(&source, &check, Some(inventory)).await?;
    let recovered = volume.read(path)?;
    run_project(&source, &check, Some(inventory)).await?;
    assert_eq!(volume.read(path)?, recovered);
    run_project(
        &source.replace("id=\"app\"", "id=\"other\""),
        "check(!a.tasks.find().length,'private');",
        Some(inventory),
    )
    .await?;
    volume.write(path, b"{")?;
    let error = run_project(&source, "", Some(inventory)).await.unwrap_err();
    assert!(format!("{error:#}").contains("tool journal"), "{error:#}");
    Ok(())
}

#[tokio::test]
async fn recovery_continues_generation_from_confirmed_tool_result() -> Result<()> {
    use http::{Router, Server, routing::post};
    use serde_json::{Value, json};
    use std::{
        fs,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };
    let (tx, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let gate = release.clone();
    let count = Arc::new(AtomicUsize::new(0));
    let route = post(move |body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let n = count.fetch_add(1, Ordering::SeqCst);
        tx.send(request).unwrap();
        let choice = if n == 0 {
            json!({"finish_reason":"tool_calls","message":{"role":"assistant","content":null,
                "tool_calls":[{"id":"provider","type":"function","function":{"name":"stock","arguments":"{}"}}]}})
        } else {
            if n == 1 {
                gate.notified().await;
            }
            json!({"finish_reason":"stop","message":{"role":"assistant","content":"verified"}})
        };
        json!({"choices":[choice],"usage":{"prompt_tokens":12,"completion_tokens":3,"total_tokens":15}}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let dir = tempfile::tempdir()?;
    let source = CONFIG
        .replace(
            "https://example.invalid",
            &format!("http://{}", server.local_addr()),
        )
        .replace(
            "[agent.context]",
            "[agent.recovery]\nvolume='journal'\n[agent.context]",
        )
        .replace(
            "module=\"app\"\nhandler=\"unused\"",
            "module='inventory'\nhandler='stock'",
        )
        + &format!(
            "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n[[volume]]\nid='journal'\npath='{}'\n",
            dir.path().display()
        );
    let project = tempfile::tempdir()?;
    fs::write(
        project.path().join("inventory.js"),
        "export function stock(){return 'in stock';}",
    )?;
    fs::write(
        project.path().join("main.js"),
        r#"
        const a=Agent.get("a");
        const t=a.tasks.create(Task.builder().setLimits({maxSteps:3,maxToolCalls:1}).setMessage("check").build());
        a.run(t);
        await t.wait();
    "#,
    )?;
    let config = toml::from_str::<ConfigFile>(&source)?.resolve(project.path())?;
    let (_tx, stop) = watch::channel(false);
    // Kill the first runtime with the second generation in flight.
    let interrupted = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut runtime=Box::pin(Builder::new(config).run(stop));
        tokio::select! {
            result=&mut runtime => {result?; anyhow::bail!("unexpected runtime exit")},
            second=async {requests.recv().await.unwrap(); requests.recv().await.unwrap()}=>Ok::<_,anyhow::Error>(second)
        }
    }).await??;
    release.notify_one();
    assert_eq!(interrupted["messages"][3]["content"], "in stock");
    let volume = volume::Volume::open(dir.path(), false)?;
    let path = volume.list()?.pop().unwrap();
    let bytes = volume.read(&path)?;
    let id = path
        .rsplit('/')
        .next()
        .unwrap()
        .strip_suffix(".json")
        .unwrap();
    let inventory = Some("export function stock(){throw Error('repeated');}");
    let mut exhausted: Value = serde_json::from_slice(&bytes)?;
    exhausted["lineage"][0]["steps"] = 3.into();
    volume.write(&path, &serde_json::to_vec(&exhausted)?)?;
    run_project(
        &source,
        r#"
        const [t]=a.tasks.find();
        await t.wait();
        check(t.error.code==="STEP_LIMIT" && t.usage.steps===3,"no free attempts");
    "#,
        inventory,
    )
    .await?;
    assert!(requests.try_recv().is_err());
    volume.write(&path, &bytes)?;
    for changed in [
        source.replace("instruction=\"Help\"", "instruction='Changed'"),
        source.replace("actions=[\"view\",\"run\"]", "actions=['view']"),
        source.replace("actions=[\"view\",\"call\"]", "actions=['view']"),
    ] {
        run_project(&changed,r#"
            const [t]=a.tasks.find();
            check(t.status==="failed" && t.error.code==="RECOVERY_FAILED" && !a.stats.running,"unsafe resume");
        "#,inventory).await?;
        assert!(requests.try_recv().is_err());
        volume.write(&path, &bytes)?;
    }
    let verify = format!(
        r#"
        const t=a.tasks.get("{id}");
        await t.wait();
        const events=type=>t.events.find({{filter:e=>e.type===type}});
        check(t.status==="completed" && t.result.message.content==="verified","completed");
        check(events("toolCall").length===1 && events("toolResult").length===1 &&
            events("toolResult")[0].data.result==="in stock" && !events("toolResultUnknown").length,"only once");
        check(events("final").length===1 && events("modelStart").length===3 &&
            new Set(events("modelStart").map(e=>e.data.requestId)).size===3,"attempts");
        const usage=events("usage");
        check(usage.length===3 && usage.every((e,i)=>e.data.requestId===events("modelStart")[i].data.requestId) &&
            usage[1].data.incomplete && usage[1].data.durationMs===null && t.usage.incomplete,"interrupted usage");
        check(t.usage.steps===3 && t.usage.totalTokens===30 && t.usage.toolCalls===1 &&
            t.limits.maxSteps===3 && t.limits.maxToolCalls===1,"budget");
    "#
    );
    run_project(&source, &verify, inventory).await?;
    let resumed = requests.try_recv()?;
    assert_eq!(resumed["messages"], interrupted["messages"]);
    assert_eq!(resumed["tools"], interrupted["tools"]);
    run_project(&source, &verify, inventory).await?;
    assert!(requests.try_recv().is_err());
    server.stop().await?;
    Ok(())
}

fn recovery_waits_source(server: &http::Server, dir: &std::path::Path) -> String {
    publishing()
        .replace(
            "https://example.invalid",
            &format!("http://{}", server.local_addr()),
        )
        .replace("\"manage\"", "\"manage\",\"approve\",\"send\"")
        .replace(
            "module=\"app\"\nhandler=\"unused\"",
            "module='inventory'\nhandler='stock'\napproval='always'\ncontext=['call_id']",
        )
        .replace("tools=[\"stock\"]", "tools=['stock','request_input']")
        .replace(
            "[[role.model]]",
            "[[role.tool]]\nid='request_input'\nactions=['view','call']\n[[role.model]]",
        )
        .replace(
            "[agent.context]",
            "[agent.recovery]\nvolume='journal'\n[agent.context]",
        )
        + &format!(
            "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n[[volume]]\nid='journal'\npath='{}'\n",
            dir.display()
        )
}

#[tokio::test]
async fn recovery_restores_created_and_queued_tasks_before_the_first_step() -> Result<()> {
    let server = stock_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_waits_source(&server, dir.path());
    let inventory = Some("export function stock(){throw Error('no approval');}");
    let run = async |code: &str| run_project(&source, code, inventory).await;
    run(r#"
        await a.pause();
        const ctx=a.contexts.create(Context.builder().setConcurrency("sequential").build());
        const create=key=>ctx.tasks.create(Task.builder().setDetached(true).setMessage(key).setMetadata({key}).build());
        create("draft");
        const later=create("later");
        a.run(create("first"));
        a.run(later);
        check(a.stats.queued===2 && !a.stats.running,"admitted");
    "#).await?;
    run(r#"
        const [ctx]=a.contexts.find();
        const get=key=>ctx.tasks.find({filter:t=>t.metadata.key===key})[0];
        const draft=get("draft"), first=get("first"), later=get("later");
        await first.wait({timeout:2000});
        check(first.status==="approvalRequired" && later.status==="submitted" && !later.startedAt,"queue order");
        check(first.events.find({filter:e=>e.data.status==="submitted"}).length===1 &&
            first.events.find({filter:e=>e.type==="modelStart"}).length===1,"single submission");
        check(draft.status==="created" && draft.events.find().length===2 &&
            !draft.executorId && !draft.startedAt && a.tasks.get(draft.id).contextId===ctx.id,"still created");
        await later.cancel();
        await first.cancel();
        a.run(draft);
        await draft.wait({timeout:2000});
        check(draft.status==="approvalRequired" && draft.approvals.find()[0].arguments.sku==="draft","explicit run");
        await draft.cancel();
    "#).await?;
    run(r#"
        const tasks=a.tasks.find();
        check(tasks.length===3 && tasks.every(t=>t.status==="canceled") && !a.stats.queued,"no replay");
    "#).await?;
    server.stop().await?;
    Ok(())
}

#[tokio::test]
async fn recovery_keeps_rejection_and_model_failure_without_replaying_events() -> Result<()> {
    use http::{Router, Server, http::StatusCode, routing::post};
    let route = post(|| async { (StatusCode::FORBIDDEN, "private provider diagnostics") });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_waits_source(&server, dir.path()).replace(
        "[agent.context]",
        "[agent.limits]\nmax_queue_size=1\n[agent.context]",
    );
    let inventory = Some("export function stock(){throw Error('unexpected dispatch');}");
    let verify = r#"
        const tasks=a.tasks.find();
        check(tasks.length===2 && !a.stats.queued && !a.stats.running,"terminal");
        for (const t of tasks) {
            const events=t.events.find(), failure=events.at(-2), last=events.at(-1);
            check(last.type==="status" && last.data.status===t.status && last.timestamp===t.finishedAt &&
                failure.type==="error" && failure.data.fatal && failure.data.error.code===t.error.code &&
                events.filter(e=>e.type==="error").length===1 && (await t.wait())===t,"failure events");
            if (t.metadata.key==="rejected") {
                check(t.status==="rejected" && !t.executorId && !t.startedAt && !t.usage.steps &&
                    t.error instanceof AgentError && t.error.code==="QUEUE_FULL","rejected");
            } else {
                check(t.status==="failed" && t.executorId==="a" && t.usage.steps===1 &&
                    t.error instanceof ModelError && t.error.code==="MODEL_AUTH_FAILED" &&
                    t.error.source==="model" && t.error.details.modelId==="chat" &&
                    !JSON.stringify(events).includes("private provider diagnostics"),"model failure");
            }
        }
    "#;
    run_project(&source, &format!(r#"
        await a.pause();
        const launch=key=>a.run(a.tasks.create(Task.builder().setMessage(key).setMetadata({{key}}).build()));
        const model=launch("model");
        launch("rejected");
        await a.resume();
        await model.wait();
        {verify}
    "#),inventory).await?;
    server.stop().await?;
    let volume = volume::Volume::open(dir.path(), false)?;
    let saved = volume
        .list()?
        .into_iter()
        .map(|p| volume.read(&p).map(|data| (p, data)))
        .collect::<volume::Result<Vec<_>>>()?;
    assert_eq!(saved.len(), 2);
    for _ in 0..2 {
        run_project(&source, verify, inventory).await?;
        for (path, data) in &saved {
            assert_eq!(volume.read(path)?, *data);
        }
    }
    Ok(())
}

#[tokio::test]
async fn recovery_keeps_waits_and_decisions_across_restarts() -> Result<()> {
    let server = stock_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_waits_source(&server, dir.path());
    let inventory = Some("export function stock({sku},ctx){return sku+'-'+ctx.callId;}");
    let shared = r#"
        const get=key=>a.tasks.find({filter:t=>t.metadata.key===key})[0];
        const events=(t,type)=>t.events.find({filter:e=>e.type===type}).map(e=>e.data);
    "#;
    let run =
        async |code: &str| run_project(&source, &format!("{shared}\n{code}"), inventory).await;
    run(r#"
        const launch=key=>a.run(a.tasks.create(Task.builder().setDetached(true)
            .setMetadata({key}).setMessage(key).setLimits({maxSteps:2,maxToolCalls:2}).build()));
        const paused=launch("paused");
        await paused.pause();
        const ask=launch("ask"), pair=launch("pair");
        await ask.wait();
        await pair.wait();
        check(ask.status==="inputRequired" && pair.status==="approvalRequired" &&
            paused.status==="paused" && !paused.startedAt,"initial waits");
    "#)
    .await?;
    run(r#"
        await a.pause();
        const ask=get("ask"),pair=get("pair"),paused=get("paused");
        check(a.stats.waiting===2 && a.stats.paused===1 && !a.stats.running,"restored slots");
        check(ask.status==="inputRequired" && pair.status==="approvalRequired" && paused.status==="paused","restored");
        const [q]=events(ask,"inputRequired");
        try {await ask.send({message:"bad",callId:"stale"});throw Error("accepted stale reply");}
        catch(e){if(e.code!=="TASK_INVALID_STATE")throw e;}
        await ask.send({message:"north",callId:q.callId});
        const [item]=pair.approvals.find();
        check(item.status==="pending" && item.arguments.sku==="pair" &&
            item.callId===events(pair,"toolCall")[0].callId,"pending approval");
        await item.approve();
        await paused.resume();
        check([ask,pair,paused].every(t=>t.status==="submitted"),"continuations queued");
    "#).await?;
    run(r#"
        const ask=get("ask"),pair=get("pair"),paused=get("paused");
        for (const t of [ask,pair,paused]) await t.wait();
        check(ask.status==="completed" && ask.result.message.content==="north" &&
            ask.usage.steps===2 && ask.usage.toolCalls===1 && events(ask,"inputRequired").length===1,"answered once");
        const items=pair.approvals.find();
        check(items.length===2 && items[0].status==="approved" && items[1].status==="pending" &&
            items[1].arguments.sku==="other" && events(pair,"toolResult")[0].result==="pair-"+items[0].callId,"second approval");
        check(paused.status==="approvalRequired" && paused.usage.steps===1,"first start");
        await paused.cancel();
    "#).await?;
    run(r#"
        const pair=get("pair"), [first,second]=pair.approvals.find();
        check(get("paused").status==="canceled" && get("paused").approvals.find()[0].status==="canceled","explicit cancel");
        try {await first.approve();throw Error("approved twice");}
        catch(e){if(e.code!=="TASK_INVALID_STATE") throw e;}
        await second.reject("stop");
        await pair.wait();
        check(pair.status==="completed" && pair.usage.steps===2 && pair.usage.toolCalls===2 &&
            events(pair,"toolCall").length===2 && events(pair,"toolResult").length===2 &&
            events(pair,"toolResult")[1].result.error.code==="TOOL_ACCESS_DENIED","denied once");
    "#).await?;
    run(r#"
        const pair=get("pair");
        check(pair.status==="completed" && pair.approvals.find().map(x=>x.status).join()==="approved,rejected","saved decisions");
        check(get("ask").messages.find().some(m=>m.content==="north"),"saved answer");
    "#).await?;
    server.stop().await?;
    Ok(())
}

#[tokio::test]
async fn recovery_expires_overdue_input_and_approval_before_dispatch() -> Result<()> {
    let server = stock_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_waits_source(&server, dir.path());
    let inventory = Some("export function stock(){throw Error('expired approval');}");
    run_project(&source,r#"
        for(const key of ["ask","stock"]){
            const t=a.run(a.tasks.create(Task.builder().setDetached(true).setMessage(key).setMetadata({key}).build()));
            await t.wait();
            check(t.status===(key==="ask"?"inputRequired":"approvalRequired"),"waiting");
        }
    "#,inventory).await?;
    let volume = volume::Volume::open(dir.path(), false)?;
    let paths = volume.list()?;
    assert_eq!(paths.len(), 2);
    // Expire the original absolute deadlines without a wall-clock sleep.
    for path in paths {
        let mut saved: serde_json::Value = serde_json::from_slice(&volume.read(&path)?)?;
        let event = saved["lineage"][0]["events"]
            .as_array_mut()
            .unwrap()
            .last_mut()
            .unwrap();
        let mut data: serde_json::Value = serde_json::from_str(event["data"].as_str().unwrap())?;
        data["expiresAt"] = event["meta"]["timestamp"].clone();
        event["data"] = data.to_string().into();
        volume.write(&path, &serde_json::to_vec(&saved)?)?;
    }
    let verify = r#"
            const [ask]=a.tasks.find({filter:t=>t.metadata.key==="ask"});
            const [stock]=a.tasks.find({filter:t=>t.metadata.key==="stock"});
            check(ask.status==="expired" && ask.error.code==="TASK_EXPIRED" &&
                ask.events.find({filter:e=>e.type==="error"}).length===1,"expired input");
            await stock.wait();
            check(stock.status==="completed" && stock.approvals.find()[0].status==="expired" &&
                stock.events.find({filter:e=>e.type==="approvalExpired"}).length===1 &&
                JSON.parse(stock.result.message.content).error.code==="TOOL_ACCESS_DENIED","expired approval");
    "#;
    run_project(&source, verify, inventory).await?;
    server.stop().await?;
    run_project(&source, verify, inventory).await?;

    // Legacy Expired stored just the timestamp, before appending the last two events.
    let mut legacy = false;
    for path in volume.list()? {
        let mut saved: serde_json::Value = serde_json::from_slice(&volume.read(&path)?)?;
        if saved["state"].get("Failure").is_some() {
            let events = saved["lineage"][0]["events"].as_array_mut().unwrap();
            let at = events.last().unwrap()["meta"]["timestamp"].clone();
            events.truncate(events.len() - 2);
            saved["state"] = serde_json::json!({"Expired":{"at":at}});
            volume.write(&path, &serde_json::to_vec(&saved)?)?;
            legacy = true;
        }
    }
    assert!(legacy);
    run_project(&source, verify, inventory).await?;
    Ok(())
}

#[tokio::test]
async fn recovery_keeps_sequential_context_in_submission_order() -> Result<()> {
    let server = stock_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_waits_source(&server, dir.path());
    let inventory = Some("export function stock(){throw Error('no approval');}");
    run_project(&source,r#"
        const ctx=a.contexts.create(Context.builder().setConcurrency("sequential").build());
        const create=key=>ctx.tasks.create(Task.builder().setDetached(true).setMessage(key).setMetadata({key}).build());
        const later=create("later"),first=create("first");
        await a.pause();
        a.run(first);
        a.run(later);
        await later.pause();
        await first.pause();
    "#,inventory).await?;
    run_project(&source,r#"
        const get=key=>a.tasks.find({filter:t=>t.metadata.key===key})[0];
        const first=get("first"), later=get("later");
        await a.pause();
        await later.resume();
        await first.resume();
        await a.resume();
        await first.wait({timeout:2000});
        check(first.status==="approvalRequired" && later.status==="submitted" && !later.startedAt,"context head");
        await first.cancel();
        await later.wait({timeout:2000});
        check(later.status==="approvalRequired","released");
        await later.cancel();
    "#,inventory).await?;
    server.stop().await?;
    Ok(())
}

fn recovery_tree_source(server: &http::Server, dir: &std::path::Path) -> String {
    delegated_input(server).replace(
        "[agent.context]",
        "[agent.recovery]\nvolume='journal'\n[agent.context]",
    ) + &format!("\n[[volume]]\nid='journal'\npath='{}'\n", dir.display())
}

#[tokio::test]
async fn recovery_routes_nested_input_and_keeps_shared_budget() -> Result<()> {
    let (server, _) = input_handler_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_tree_source(&server, dir.path());
    let run = async |code: &str| run_with(&source, code).await;
    run(r#"
        const make=key=>Task.builder().setDetached(true).setMessage("private "+key).setMetadata({key});
        const root=a.tasks.create(make("root").setLimits({maxSteps:4,maxTokens:10000}).build());
        const branch=root.subtasks.create(make("branch").setLimits({maxTokens:8000}).build());
        const leaf=branch.subtasks.create(make("leaf").build()).delegate(b);
        await root.wait({timeout:2000});
        check(root.status==="inputRequired" && leaf.status==="inputRequired","delegated question");
    "#).await?;
    let shared = r#"
        const get=key=>a.tasks.find({filter:t=>t.metadata.key===key})[0];
        const root=get("root"), branch=get("branch"), leaf=get("leaf");
        const questions=t=>t.events.find({filter:e=>e.type==="inputRequired"}).map(e=>e.data);
        check(leaf.parent.parent.id===root.id && branch.subtasks.get(leaf.id).id===leaf.id &&
            leaf.ownerId==="a" && leaf.executorId==="b" && !b.tasks.find().length,"local tree");
        check(branch.limits.maxSteps===4 && leaf.limits.maxSteps===2 && leaf.limits.maxTokens===8000,"inherited limits");
    "#;
    run(&format!(r#"{shared}
        const [q]=questions(root);
        check(root.status==="inputRequired" && !root.executorId && branch.status==="created" &&
            leaf.status==="inputRequired" && questions(root).length===1 && q.sourceTaskId===leaf.id &&
            q.callId===questions(leaf)[0].callId && q.expiresAt===questions(leaf)[0].expiresAt,"same question");
        check(root.usage.tree.totalTokens===5 && branch.usage.tree.totalTokens===5,"shared usage");
        await b.pause();
        await root.send({{message:"answer",callId:q.callId}});
        check(root.status==="created" && leaf.status==="submitted" && b.stats.queued===1,"released");
    "#)).await?;
    run(&format!(
        r#"{shared}
        await leaf.wait({{timeout:2000}});
        check(leaf.status==="completed" && leaf.result.message.content==="answer" &&
            root.status==="created" && root.messages.find().length===1,"only leaf received input");
        check(leaf.usage.steps===2 && root.usage.tree.totalTokens===10,"no repeated step");
    "#
    ))
    .await?;
    server.stop().await?;
    run(&format!(
        r#"{shared}
        check(root.usage.tree.totalTokens===10 && branch.usage.tree.totalTokens===10 &&
            leaf.status==="completed" && leaf.usage.totalTokens===10,"durable tree usage");
        await root.cancel();
        check(branch.status==="canceled" && leaf.status==="completed","cascade");
    "#
    ))
    .await?;
    Ok(())
}

#[tokio::test]
async fn recovery_holds_parent_reply_until_delegated_child_completes() -> Result<()> {
    let (server, _) = input_handler_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_tree_source(&server, dir.path());
    let run = async |code: &str| run_with(&source, code).await;
    run(r#"
        const request=key=>Task.builder().setDetached(true).setMessage("private "+key).build();
        await b.pause();
        const root=a.tasks.create(request("parent"));
        root.subtasks.create(request("child")).delegate(b);
        a.run(root);
        await root.wait();
        const after=root.events.find().at(-1).id;
        await root.send({message:"parent reply"});
        for await(const e of root.events.subscribe({after})) {
            if(e.type==="usage" && root.usage.totalTokens===10) break;
        }
        check(root.status==="working" && !root.result && a.stats.waiting===1,"parked");
    "#)
    .await?;
    let shared = r#"
        const [root]=a.tasks.find({filter:t=>!t.parentId});
        const [child]=root.subtasks.find();
        const questions=root.events.find({filter:e=>e.type==="inputRequired"});
    "#;
    run(&format!(
        r#"{shared}
        await root.wait({{timeout:2000}});
        check(root.status==="inputRequired" && child.status==="inputRequired" &&
            root.usage.steps===2 && !root.result,"wait for child");
    "#
    ))
    .await?;
    run(&format!(r#"{shared}
        check(questions.length===2 && questions[1].data.sourceTaskId===child.id,"one visible child question");
        await b.pause();
        await root.send({{message:"child reply",callId:questions[1].data.callId}});
        check(root.status==="working" && !root.result && a.stats.waiting===1,"still parked");
    "#)).await?;
    let verify = format!(
        r#"{shared}
        await root.wait({{timeout:2000}});
        check(child.status==="completed" && child.result.message.content==="child reply" &&
            root.status==="completed" && root.result.message.content==="parent reply","both results");
        check(root.usage.steps===2 && root.usage.tree.totalTokens===20 &&
            root.events.find({{filter:e=>e.type==="final"}}).length===1,"exactly one final");
    "#
    );
    run(&verify).await?;
    server.stop().await?;
    run(&verify).await?;
    Ok(())
}

#[tokio::test]
async fn recovery_rechecks_local_delegation_before_dispatch() -> Result<()> {
    let server = stock_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_tree_source(&server, dir.path());
    run_with(
        &source,
        r#"
        await b.pause();
        const request=Task.builder().setDetached(true).setMessage("ask").build();
        const root=a.tasks.create(request);
        const t=root.subtasks.create(request).delegate(b);
        check(t.status==="submitted" && t.executorId==="b" && b.stats.queued===1,"delegated");
    "#,
    )
    .await?;
    server.stop().await?;
    let volume = volume::Volume::open(dir.path(), false)?;
    let saved = volume
        .list()?
        .into_iter()
        .map(|p| volume.read(&p).map(|data| (p, data)))
        .collect::<volume::Result<Vec<_>>>()?;
    assert_eq!(saved.len(), 2);
    for changed in [
        source.replace("actions=[\"delegate\"]", "actions=['view']"),
        source.replace("max_steps=2", "max_steps=3"),
        source.replace("actions=[\"view\",\"run\",\"manage\"]", "actions=['view']"),
    ] {
        assert_ne!(changed, source);
        for (path, data) in &saved {
            volume.write(path, data)?;
        }
        let verify = r#"
            const [root]=a.tasks.find({filter:t=>!t.parentId});
            const [t]=root.subtasks.find();
            check(root.status==="created","known rejection leaves parent available");
            check(t.status==="failed" && t.error.code==="RECOVERY_FAILED" && !t.startedAt &&
                !a.stats.queued && !b.stats.queued,"blocked changed delegation");
        "#;
        run_with(&changed, verify).await?;
        run_with(&source, verify).await?;
    }
    Ok(())
}

#[tokio::test]
async fn recovery_keeps_own_answer_separate_from_forwarded_input() -> Result<()> {
    let (server, _) = input_handler_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_tree_source(&server, dir.path());
    run_with(
        &source,
        r#"
        const make=key=>Task.builder().setDetached(true).setMessage("private "+key).build();
        const root=a.run(a.tasks.create(make("root")));
        await root.wait();
        const sub=root.subtasks.create(make("child")).delegate(b);
        await sub.wait();
        const questions=()=>root.events.find({filter:e=>e.type==="inputRequired"});
        check(questions().length===1,"parent question first");
        await root.send({message:"original"});
        check(questions().length===2 && questions()[1].data.sourceTaskId===sub.id,"forwarded");
    "#,
    )
    .await?;
    run_with(&source,r#"
        const [root]=a.tasks.find({filter:t=>!t.parentId});
        const [sub]=root.subtasks.find();
        const [own, forwarded]=root.events.find({filter:e=>e.type==="inputRequired"});
        check(root.status==="inputRequired" && forwarded.data.sourceTaskId===sub.id,"still waiting");
        try {await root.send({message:"late",callId:own.data.callId});throw Error("accepted stale answer");}
        catch(e){if(e.code!=="TASK_INVALID_STATE")throw e;}
        await root.send({message:"only child",callId:forwarded.data.callId});
        await root.wait({timeout:2000});
        check(root.result.message.content==="original" && sub.result.message.content==="only child" &&
            root.usage.tree.totalTokens===20 && root.events.find({filter:e=>e.type==="toolResult"}).length===1,
            "separate continuations");
    "#).await?;
    server.stop().await?;
    Ok(())
}

fn recovery_fork_source(server: &http::Server, dir: &std::path::Path) -> String {
    recovery_tree_source(server, dir)
        .replace(
            "[[role.tool]]\nid=\"stock\"",
            "[[role.model]]\nid='other'\nactions=['run']\n[[role.tool]]\nid=\"stock\"",
        )
        .replace(
            "tools=['request_input']\nroles",
            "tools=['request_input','stock']\nroles",
        )
        + &format!(
            "\n[runtime]\nmax_temporary_agents=1\n[[model]]\nid='other'\nengine='openai-chat'\nmodel='Other'\nbase_url='http://{}/v1/'\n",
            server.local_addr()
        )
}

#[tokio::test]
async fn recovery_fork_shares_one_executor_until_disposal() -> Result<()> {
    let (server, _) = input_handler_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_fork_source(&server, dir.path());
    let run = async |code: &str| run_with(&source, code).await;
    run(r#"
        const child=a.fork({model:"other",instruction:"Ask",tools:["request_input"]});
        const request=Task.builder().setDetached(true).setMessage("private where").build();
        const root=a.tasks.create(request);
        const first=root.subtasks.create(request).delegate(child);
        await root.wait({timeout:2000});
        check(first.status==="inputRequired","first question");
        await child.pause();
        const second=root.subtasks.create(request).delegate(child);
        await second.pause();
    "#)
    .await?;
    let shared = r#"
        const [root]=a.tasks.find({filter:t=>!t.parentId});
        const q=root.events.find({filter:e=>e.type==="inputRequired"})[0].data;
        const first=root.subtasks.get(q.sourceTaskId);
        const [second]=root.subtasks.find({filter:t=>t.id!==first.id});
        check(first.executorId===q.sourceAgentId && second.executorId===first.executorId,"shared ID");
    "#;
    run(&format!(
        r#"{shared}
        const child=a.children.get(first.executorId);
        check(child.parent===a && a.children.find().length===1 && child.instruction==="Ask" &&
            child.model==="other" && child.tools.join()==="request_input","restored fork");
        expect(ReferenceError,()=>Agent.get(child.id));
        check(first.status==="inputRequired" && second.status==="paused","same phases");
        try {{await child.dispose();throw Error("disposed busy child");}}
        catch(e){{if(e.code!=="AGENT_BUSY")throw e;}}
        await root.send({{callId:q.callId,message:"here"}});
        await first.wait({{timeout:2000}});
        check(first.result.message.content==="here" && first.usage.steps===2,"continued once");
        await second.cancel();
        await child.dispose();
        check(!a.children.find().length,"disposed");
    "#
    ))
    .await?;
    server.stop().await?;
    run(&format!(
        r#"{shared}
        check(!a.children.find().length && first.status==="completed" &&
            second.status==="canceled","only history remains");
        const next=a.fork();
        check(next.id!==first.executorId,"retired ID reserved");
        await next.dispose();
        await root.cancel();
    "#
    ))
    .await
}

#[tokio::test]
async fn recovery_fork_rechecks_access_capacity_and_model() -> Result<()> {
    let server = stock_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_fork_source(&server, dir.path());
    run_with(
        &source,
        r#"
        const child=a.fork({model:"other",tools:[]});
        await child.pause();
        a.tasks.create(Task.builder().setDetached(true).setMessage("ask").build()).delegate(child);
    "#,
    )
    .await?;
    server.stop().await?;
    let volume = volume::Volume::open(dir.path(), false)?;
    let [path]: [String; 1] = volume.list()?.try_into().unwrap();
    let data = volume.read(&path)?;
    for changed in [
        source.replace("\"fork\",", ""),
        source.replace("max_temporary_agents=1", "max_temporary_agents=0"),
        source.replace("model='Other'", "model='Changed'"),
        source.replace("[[role.model]]\nid='other'\nactions=['run']", ""),
    ] {
        assert_ne!(source, changed);
        volume.write(&path, &data)?;
        let verify = r#"
            const [t]=a.tasks.find();
            check(t.status==="failed" && t.error.code==="RECOVERY_FAILED" && !t.startedAt &&
                !a.children.find().length,"refused without allocating a fork");
        "#;
        run_with(&changed, verify).await?;
        run_with(&source, verify).await?;
    }
    Ok(())
}

#[tokio::test]
async fn recovery_fork_own_context_and_delegation_share_nested_agents() -> Result<()> {
    let (server, _) = input_handler_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_fork_source(&server, dir.path())
        .replace("max_temporary_agents=1", "max_temporary_agents=2");
    let run = async |code: &str| run_with(&source, code).await;
    run(r#"
        const child=a.fork({model:"other", instruction:"Ask", tools:["request_input"]});
        const worker=child.fork({instruction:"Worker"});
        const ctx=worker.contexts.create(Context.builder().setConcurrency("sequential").build());
        const request=Task.builder().setDetached(true).setMessage("private where")
            .setMetadata({child:child.id,worker:worker.id,ctx:ctx.id}).build();
        const own=worker.run(ctx.tasks.create(request));
        await own.wait({timeout:2000});
        check(own.status==="inputRequired","own question");
        await worker.pause();
        const delegated=child.tasks.create(request).delegate(worker);
        await delegated.pause();
    "#)
    .await?;
    let volume = volume::Volume::open(dir.path(), false)?;
    let path = volume.list()?.remove(0);
    let original = volume.read(&path)?;
    let mut conflicting: serde_json::Value = serde_json::from_slice(&original)?;
    conflicting["forks"][0][1]["instruction"] = "Different owner".into();
    volume.write(&path, &serde_json::to_vec(&conflicting)?)?;
    let error = run("").await.unwrap_err();
    assert!(format!("{error:#}").contains("conflicting temporary agent identity"));
    volume.write(&path, &original)?;
    let shared = r#"
        const [child]=a.children.find();
        const [worker]=child.children.find();
        const [own]=worker.tasks.find(), [delegated]=child.tasks.find();
        check(!a.tasks.find().length && !a.contexts.find().length && child.id===own.metadata.child &&
            worker.id===own.metadata.worker && child.instruction==="Ask" && worker.instruction==="Worker" &&
            worker.model==="other" && worker.tools.join()==="request_input","owner path");
        check(own.ownerId===worker.id && own.executorId===worker.id &&
            delegated.ownerId===child.id && delegated.executorId===worker.id,"two registries");
        const ctx=worker.contexts.get(own.metadata.ctx);
        check(ctx.concurrency==="sequential" && ctx.tasks.get(own.id).id===own.id,"context");
        expect(ReferenceError,()=>child.tasks.get(own.id));
        expect(ReferenceError,()=>a.tasks.get(delegated.id));
    "#;
    run(&format!(r#"{shared}
        check(own.status==="inputRequired" && delegated.status==="paused","restored phases");
        await own.send({{message:"here"}});
        await own.wait({{timeout:2000}});
        check(own.result.message.content==="here" && own.usage.steps===2,"continued once");
        const more=worker.run(ctx.tasks.create(Task.builder().setDetached(true).setMessage("private next").build()));
        await more.wait({{timeout:2000}});
        check(more.status==="inputRequired","new checkpoint");
    "#)).await?;
    server.stop().await?;
    run(&format!(
        r#"{shared}
        const [more]=ctx.tasks.find({{filter:t=>t.id!==own.id}});
        check(own.status==="completed" && more.status==="inputRequired" &&
            delegated.status==="paused","history and live tasks");
        await more.cancel();
        await delegated.cancel();
        await worker.dispose();
        await child.dispose();
    "#
    ))
    .await?;
    run(r#"
        check(!a.children.find().length && !a.tasks.find().length,"history does not revive owner");
        const helper=a.fork();
        check(!helper.tasks.find().length,"isolated replacement");
        await helper.dispose();
    "#)
    .await
}

#[tokio::test]
async fn recovery_fork_own_task_checks_path_before_allocating() -> Result<()> {
    let server = stock_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_fork_source(&server, dir.path())
        .replace("max_temporary_agents=1", "max_temporary_agents=2")
        .replace("\"fork\",\"delegate\"", "\"fork\"");
    run_with(&source,r#"
        const child=a.fork({model:"other"}).fork({tools:[]});
        await child.pause();
        const task=child.run(child.tasks.create(Task.builder().setDetached(true).setMessage("ask").build()));
        await task.pause();
    "#).await?;
    server.stop().await?;
    let volume = volume::Volume::open(dir.path(), false)?;
    let [path]: [String; 1] = volume.list()?.try_into().unwrap();
    let data = volume.read(&path)?;
    run_with(
        &source,
        r#"
        const [parent]=a.children.find();
        const [worker]=parent.children.find();
        const [task]=worker.tasks.find();
        check(task.status==="paused" && !task.startedAt,"no delegate permission needed");
        await task.cancel();
    "#,
    )
    .await?;
    for changed in [
        source.replace("max_temporary_agents=2", "max_temporary_agents=1"),
        source.replace(",\"fork\"", ""),
        source.replace("model='Other'", "model='Changed'"),
    ] {
        assert_ne!(source, changed);
        volume.write(&path, &data)?;
        let verify = r#"
            check(!a.children.find().length && !a.tasks.find().length,"no partial owner");
        "#;
        run_with(&changed, verify).await?;
        let saved: serde_json::Value = serde_json::from_slice(&volume.read(&path)?)?;
        let events = saved["lineage"][0]["events"].as_array().unwrap();
        let error: agent::Event = serde_json::from_value(events[events.len() - 2].clone())?;
        assert_eq!(error.data["error"]["code"], "RECOVERY_FAILED");
        run_with(&source, verify).await?;
    }
    Ok(())
}

fn recovery_remote_source(address: std::net::SocketAddr, dir: &std::path::Path) -> String {
    remote_source(address)
        .replace(
            "[agent.context]",
            "[agent.recovery]\nvolume='journal'\n[agent.context]",
        )
        .replace(
            "[agent.a2a]",
            "[agent.recovery]\nvolume='journal'\n[agent.a2a]",
        )
        + &format!("\n[[volume]]\nid='journal'\npath='{}'\n", dir.display())
}

#[tokio::test]
async fn recovery_a2a_observes_each_send_once_across_restarts() -> Result<()> {
    a2a_observes_each_send_once_across_restarts(None).await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn recovery_database_a2a_observes_each_send_once_across_restarts() -> Result<()> {
    let (admin, connection, name) = recovery_database_fixture().await?;
    let result = a2a_observes_each_send_once_across_restarts(Some(&connection)).await;
    admin
        .query(format!("REMOVE DATABASE {name}"))
        .await?
        .check()?;
    result
}

async fn a2a_observes_each_send_once_across_restarts(database: Option<&str>) -> Result<()> {
    use http::{
        Router, Server,
        http::HeaderMap,
        routing::{get, post},
    };
    use serde_json::{Value, json};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    let stage = Arc::new(AtomicUsize::new(0));
    let capabilities = stage.clone();
    let card = get(move |headers: HeaderMap| async move {
        let host = headers["host"].to_str().unwrap();
        let streaming = capabilities.load(Ordering::SeqCst) == 1;
        json!({"capabilities":{"streaming":streaming},"supportedInterfaces":[{"url":format!("http://{host}/rpc"),
            "protocolVersion":"1.0","protocolBinding":"JSONRPC","tenant":"team"}]})
        .to_string()
    });
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (phase, log) = (stage.clone(), calls.clone());
    let rpc = post(move |body: String| async move {
        let r: Value = serde_json::from_str(&body).unwrap();
        let method = r["method"].as_str().unwrap();
        let params = &r["params"];
        assert_eq!(params["tenant"], "team");
        let stage = phase.load(Ordering::SeqCst);
        let mut task =
            json!({"id":"ticket","contextId":"dialog","status":{"state":"TASK_STATE_WORKING"}});
        let result = match method {
            "SendMessage" => {
                let msg = &params["message"];
                log.lock().unwrap().push(msg.clone());
                if stage == 0 {
                    assert_eq!(msg["parts"][0]["text"], "ask");
                    assert!(msg.get("taskId").is_none());
                } else {
                    assert_eq!(stage, 2);
                    assert_eq!(msg["parts"][0]["text"], "Berlin");
                    assert_eq!(msg["taskId"], "ticket");
                    assert_eq!(msg["contextId"], "dialog");
                }
                json!({"task":task})
            }
            "GetTask" | "SubscribeToTask" => {
                assert_eq!(params["id"], "ticket");
                if method == "SubscribeToTask" {
                    assert_eq!(stage, 1);
                    task["status"] = json!({"state":"TASK_STATE_INPUT_REQUIRED","message":{"role":"ROLE_AGENT","messageId":"q","parts":[{"text":"Where?"}]}});
                    let frame = json!({"jsonrpc":"2.0","id":r["id"],"result":{"task":task}});
                    return (
                        [("content-type", "text/event-stream")],
                        format!("data: {frame}\n\n"),
                    );
                }
                if stage == 3 {
                    task["status"] = json!({"state":"TASK_STATE_COMPLETED","message":{"role":"ROLE_AGENT","messageId":"final","parts":[{"text":"done"}]}});
                }
                task
            }
            _ => panic!("unexpected method {method}"),
        };
        (
            [("content-type", "application/json")],
            json!({"jsonrpc":"2.0","id":r["id"],"result":result}).to_string(),
        )
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/card", card).route("/rpc", rpc),
        Default::default(),
    )
    .await?;
    let dir = tempfile::tempdir()?;
    let source = if let Some(connection) = database {
        format!(
            "{}\n[runtime.database]\n{connection}",
            remote_source(server.local_addr())
        )
    } else {
        recovery_remote_source(server.local_addr(), dir.path())
    };
    let run = async |code: &str| run_with(&source, code).await;
    run(r#"
        const request=Task.builder().setMessage("ask").setDetached(true).build();
        const root=a.tasks.create(request);
        const child=root.subtasks.create(request).delegate(b);
        for await(const e of child.events) if(e.type==="a2aStatus")break;
        check(child.remoteId==="ticket" && child.usage.steps===1,"accepted");
    "#)
    .await?;
    let shared = r#"
        const [root]=a.tasks.find({filter:t=>!t.parentId});
        const [t]=root.subtasks.find();
        const events=type=>t.events.find({filter:e=>e.type===type});
        check(t.remoteId==="ticket" && t.remoteContextId==="dialog" && t.executorId==="b","stable binding");
    "#;
    stage.store(1, Ordering::SeqCst);
    run(&format!(
        r#"{shared}
        await root.wait({{timeout:2000}});
        check(root.status==="inputRequired" && t.status==="inputRequired" &&
            t.usage.steps===1 && events("a2aSend").length===1,"recovered question");
    "#
    ))
    .await?;
    stage.store(2, Ordering::SeqCst);
    run(&format!(
        r#"{shared}
        const [q]=root.events.find({{filter:e=>e.type==="inputRequired"}});
        check(q.data.callId===events("inputRequired")[0].data.callId,"stable question");
        const after=t.events.find().at(-1).id;
        await root.send({{callId:q.data.callId,message:"Berlin"}});
        for await(const e of t.events.subscribe({{after}})) if(e.type==="a2aStatus")break;
        check(t.usage.steps===2 && events("a2aSend").length===2,"one continuation");
    "#
    ))
    .await?;
    stage.store(3, Ordering::SeqCst);
    let verify = format!(
        r#"{shared}
        if (t.status!=="completed") await t.wait({{timeout:2000}});
        check(t.status==="completed" && t.result.message.content==="done" && t.usage.steps===2 &&
            events("a2aStatus").length===2 && events("a2aSend").length===2 && events("final").length===1,"final once");
    "#
    );
    run(&verify).await?;
    server.stop().await?;
    run(&verify).await?;
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_ne!(calls[0]["messageId"], calls[1]["messageId"]);
    Ok(())
}

#[tokio::test]
async fn recovery_a2a_checks_endpoint_and_never_resends_without_id() -> Result<()> {
    a2a_checks_endpoint_and_never_resends_without_id(None).await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn recovery_database_a2a_checks_endpoint_and_never_resends_without_id() -> Result<()> {
    let (admin, connection, name) = recovery_database_fixture().await?;
    let result = a2a_checks_endpoint_and_never_resends_without_id(Some(&connection)).await;
    admin
        .query(format!("REMOVE DATABASE {name}"))
        .await?
        .check()?;
    result
}

async fn a2a_checks_endpoint_and_never_resends_without_id(database: Option<&str>) -> Result<()> {
    use http::{
        Router, Server,
        http::HeaderMap,
        routing::{get, post},
    };
    use serde_json::{Value, json};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    let changed = Arc::new(AtomicBool::new(false));
    let tenant = changed.clone();
    let card = get(move |headers: HeaderMap| async move {
        let host = headers["host"].to_str().unwrap();
        let tenant = if tenant.load(Ordering::SeqCst) {
            "changed"
        } else {
            "original"
        };
        json!({"supportedInterfaces":[{"url":format!("http://{host}/rpc"),
            "protocolVersion":"1.0","protocolBinding":"JSONRPC","tenant":tenant}]})
        .to_string()
    });
    let calls = Arc::new(Mutex::new(Vec::new()));
    let log = calls.clone();
    let rpc = post(move |body: String| async move {
        let r: Value = serde_json::from_str(&body).unwrap();
        let method = r["method"].as_str().unwrap();
        log.lock().unwrap().push(method.to_owned());
        assert_eq!(r["params"]["tenant"], "original");
        let result = match method {
            "SendMessage" => {
                let key = r["params"]["message"]["parts"][0]["text"].as_str().unwrap();
                if key == "lost" {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
                json!({"task":{"id":key,"contextId":"dialog","status":{"state":"TASK_STATE_INPUT_REQUIRED",
                    "message":{"role":"ROLE_AGENT","messageId":"q","parts":[{"text":"Where?"}]}}}})
            }
            "CancelTask" => {
                json!({"id":r["params"]["id"],"contextId":"dialog","status":{"state":"TASK_STATE_CANCELED"}})
            }
            _ => panic!("unexpected method {method}"),
        };
        json!({"jsonrpc":"2.0","id":r["id"],"result":result}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/card", card).route("/rpc", rpc),
        Default::default(),
    )
    .await?;
    let dir = tempfile::tempdir()?;
    let source = if let Some(connection) = database {
        format!(
            "{}\n[runtime.database]\n{connection}",
            remote_source(server.local_addr())
        )
    } else {
        recovery_remote_source(server.local_addr(), dir.path())
    };
    let run = async |code: &str| run_with(&source, code).await;
    run(r#"
        const launch=key=>b.run(b.tasks.create(Task.builder().setMessage(key).setMetadata({key}).setDetached(true).build()));
        await launch("cancel").wait();
        await launch("change").wait();
        const lost=launch("lost");
        for await(const e of lost.events) if(e.type==="a2aSend") break;
    "#).await?;
    let shared = r#"
        const get=key=>b.tasks.find({filter:t=>t.metadata.key===key})[0];
        const lost=get("lost"), canceled=get("cancel"), change=get("change");
        check(lost.status==="failed" && lost.error.code==="A2A_SEND_UNKNOWN" && !lost.remoteId,"uncertain send");
    "#;
    run(&format!(
        r#"{shared}
        check(canceled.status==="inputRequired" && change.status==="inputRequired","both waiting");
        await canceled.cancel();
        check(canceled.cancelStatus==="confirmed" && canceled.status==="canceled","remote cancel");
        try {{await change.send({{message:"forbidden"}}); throw Error("missing access check");}}
        catch(e) {{ if (!(e instanceof AccessDeniedError)) throw e; }}
    "#
    ))
    .await?;
    changed.store(true, Ordering::SeqCst);
    let before = calls.lock().unwrap().len();
    let allowed = source.replace(
        r#"actions=["view","run","manage"]"#,
        "actions=['view','run','manage','send']",
    );
    assert_ne!(source, allowed);
    run_with(&allowed, &format!(r#"{shared}
        check(canceled.cancelStatus==="confirmed" && canceled.status==="canceled","restored cancellation");
        await change.send({{message:"private"}});
        await change.wait({{timeout:2000}});
        check(change.error.code==="RECOVERY_FAILED","changed tenant");
    "#)).await?;
    server.stop().await?;
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), before);
    assert_eq!(calls.iter().filter(|m| *m == "CancelTask").count(), 1);
    Ok(())
}

fn recovery_builder_source(source: &str, dir: &std::path::Path) -> String {
    source.replace("[[instance.scheduler]]",
        "[[instance.access.volume]]\nid='journal'\nactions=['list','read','write']\n[[instance.scheduler]]")
        + &format!("\n[[volume]]\nid='journal'\npath='{}'\n",dir.display())
}

#[tokio::test]
async fn recovery_builder_waits_for_its_creator_and_rebinds_private_forks() -> Result<()> {
    let (server, _) = input_handler_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_builder_source(&delegated_input(&server), dir.path());
    let run = async |code: &str| run_with(&source, code).await;
    let build = r#"
        const draft=Agent.builder().setModel("chat").setId("helper").setInstruction("Help")
            .setTools(["request_input"]).setRecoveryVolume("journal");
        const helper=draft.build();
        check(!helper.parent && helper.id==="helper","independent");
        expect(ReferenceError,()=>Agent.get(helper.id));
        expect(AgentError,()=>draft.build());
    "#;
    run(&format!(r#"{build}
        const worker=helper.fork({{instruction:"Ask"}});
        const request=Task.builder().setMessage("private where").setMetadata({{worker:worker.id}}).build();
        const root=helper.tasks.create(request);
        const child=root.subtasks.create(request).delegate(worker);
        await root.wait({{timeout:2000}});
        check(root.status==="inputRequired" && child.status==="inputRequired","question");
        await Volume.get("signal").get("done").write(new Uint8Array([1]));
        await new Promise(()=>{{}});
    "#)).await?;
    let volume = volume::Volume::open(dir.path(), false)?;
    assert_eq!(volume.list()?.len(), 2);
    let empty = format!(
        r#"{build}
        check(!helper.tasks.find().length && !helper.children.find().length,"private journal");
        await helper.dispose();
    "#
    );
    let other = source.replace("[[instance]]\nid=\"app\"", "[[instance]]\nid='peer'");
    assert_ne!(other, source);
    run_with(&other, &empty).await?;
    run(&empty.replace("setModel(\"chat\")", "from(a)")).await?;
    run(&format!(r#"
        const unrelated=a.fork();
        {build}
        const [root]=helper.tasks.find({{filter:t=>!t.parentId}});
        const [child]=root.subtasks.find();
        const worker=helper.children.get(root.metadata.worker);
        check(unrelated.id!==worker.id && worker.id===child.executorId && root.status==="inputRequired","binding");
        const [q]=root.events.find({{filter:e=>e.type==="inputRequired"}});
        await root.send({{callId:q.data.callId,message:"here"}});
        await child.wait({{timeout:2000}});
        check(child.result.message.content==="here" && child.usage.steps===2 && root.status==="created","resume");
        await worker.dispose();
        await root.cancel();
        await helper.dispose();
        await unrelated.dispose();
    "#)).await?;
    server.stop().await?;
    run(&format!(
        r#"{build}
        const [root]=helper.tasks.find({{filter:t=>!t.parentId}});
        check(root.status==="canceled" && root.subtasks.find()[0].result.message.content==="here" &&
            !helper.children.find().length,"terminal history");
        await helper.dispose();
    "#
    ))
    .await
}

#[tokio::test]
async fn recovery_builder_validates_identity_access_and_rolls_back_bad_journal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = recovery_builder_source(CONFIG, dir.path());
    let draft = r#"
        const draft=Agent.builder().setModel("chat").setRecoveryVolume("journal");
        expect(TypeError,()=>draft.build());
        draft.setId("helper");
    "#;
    for action in ["list", "read", "write"] {
        let grants = ["list", "read", "write"]
            .into_iter()
            .filter(|x| *x != action)
            .collect::<Vec<_>>();
        let restricted = source.replace("['list','read','write']", &format!("{grants:?}"));
        run_with(
            &restricted,
            &format!(r#"{draft} expect(AccessDeniedError,()=>draft.build());"#),
        )
        .await?;
    }
    run_with(
        &source.replace("max=1", "max=2"),
        &format!(
            r#"{draft}
        try {{ draft.build(); throw Error("unstable owner"); }}
        catch(e) {{ if(e.code!=="RECOVERY_INITIATOR_UNSUPPORTED")throw e; }}
    "#
        ),
    )
    .await?;
    run_with(
        &source,
        &format!(
            r#"{draft}
        const helper=draft.build();
        const t=helper.tasks.create(Task.builder().setMessage("hello").build());
        await t.cancel();
        await helper.dispose();
    "#
        ),
    )
    .await?;
    run_with(&source,&format!(r#"{draft}
        const [file]=await Volume.get("journal").find();
        const saved=await file.read();
        await file.write(new Uint8Array([0]));
        try {{ draft.build(); throw Error("accepted invalid journal"); }}
        catch(e) {{ if(e.code!=="RECOVERY_FAILED")throw e; }}
        await file.write(saved);
        const helper=draft.build();
        check(helper.tasks.find().length===1 && helper.tasks.find()[0].status==="canceled","retry after repair");
        await helper.dispose();
    "#)).await
}

#[tokio::test]
async fn recovery_builder_records_owner_exit_without_configured_agents() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let journal = tempfile::tempdir()?;
    let mut source = recovery_builder_source(CONFIG, journal.path());
    source.replace_range(
        source.find("[[agent]]").unwrap()..source.find("[[module]]").unwrap(),
        "",
    );
    source.replace_range(
        source.find("[[instance.access.agent]]").unwrap()
            ..source.find("[[instance.access.volume]]").unwrap(),
        "",
    );
    for code in [
        r#"
        await helper.pause();
        const t=helper.run(helper.tasks.create(Task.builder().setMessage("hello").setDetached(true).build()));
        if(t.status!=="submitted")throw Error("not queued");
        "#,
        r#"
        const [t]=helper.tasks.find();
        if(!t.detached || t.status!=="canceled" || t.startedAt!==undefined)throw Error("owner exit");
        "#,
    ] {
        std::fs::write(
            dir.path().join("main.js"),
            format!(
                r#"
            const helper=Agent.builder().setId("helper").setModel("chat").setRecoveryVolume("journal").build();
            {code}
        "#
            ),
        )?;
        let config = toml::from_str::<ConfigFile>(&source)?.resolve(dir.path())?;
        let (_tx, stop) = watch::channel(false);
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            Box::pin(Builder::new(config).run(stop)),
        )
        .await??;
    }
    Ok(())
}

#[tokio::test]
async fn recovery_builder_joins_paused_executor_queue() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = recovery_builder_source(&delegation(), dir.path())
        .replace("max_queue_size=1", "max_queue_size=2");
    let setup = r#"
        await b.pause();
        const build=()=>Agent.builder().from(a).setId("helper").setRecoveryVolume("journal").build();
        const submit=owner=>owner.tasks.create(Task.builder().setMessage("hi").build()).delegate(b);
    "#;
    run_with(
        &source,
        &format!(
            r#"{setup}
        check(submit(build()).status==="submitted","delegation");
        await Volume.get("signal").get("done").write(new Uint8Array([1]));
        await new Promise(()=>{{}});
    "#
        ),
    )
    .await?;
    run_with(
        &source,
        &format!(
            r#"{setup}
        const current=submit(a);
        check(b.stats.queued===1,"before builder");
        const helper=build();
        const [restored]=helper.tasks.find();
        check(restored.status==="submitted" && restored.executorId==="b" && b.stats.queued===2 &&
            b.stats.available===0 && current.status==="submitted","merged queue");
        await restored.cancel();
        check(b.stats.queued===1 && current.status==="submitted","independent cancel");
        await current.cancel();
        await helper.dispose();
    "#
        ),
    )
    .await
}

#[tokio::test]
async fn recovery_rebinds_run_and_step_observers_without_replaying_checks() -> Result<()> {
    let server = stock_server().await?;
    let dir = tempfile::tempdir()?;
    let source = with_audit(recovery_waits_source(&server, dir.path()).replace(
        "[agent.context]",
        r#"
[agent.hooks]
before_run=[{module="inventory",handler="agent",capabilities=["channel"]}]
before_step=[{module="inventory",handler="agent",capabilities=["channel"]}]
after_model=[{module="inventory",handler="agent",capabilities=["channel"]}]
after_run=[{module="inventory",handler="agent",capabilities=["channel"]}]
[agent.task_hooks]
before_model=[{module="inventory",handler="selected",capabilities=["channel"]}]
after_step=[{module="inventory",handler="selected",capabilities=["channel"]}]
after_run=[{module="inventory",handler="selected",capabilities=["channel"]}]
[agent.context]"#,
    ));
    let inventory = Some(
        r#"
        export function stock() {}
        async function mark(c,level) {
            if(c.subject!==Access.current().executor.id || c.agent.id!=="a" ||
                c.phase==="after" && (!c.started || c.outcome!=="success")) throw Error("snapshot");
            const key=[level,c.id,c.step||0].join("-");
            await Channel.get("audit").send(Message.builder().setField(key,Bytes.copyFrom(new Uint8Array([1]))).build());
            if(c.allow)return c.allow();
        }
        export function agent(c){ return mark(c,"agent"); }
        export function selected(c){ return mark(c,"selected"); }
    "#,
    );
    let common = r#"
        const audit=Channel.get("audit");
        async function expectHook(level,name,step=0){
            const key=level+"-"+t.id+(step?"-r"+step:"")+":"+name+"-"+step;
            check((await audit.recv()).getField(key),key);
        }
    "#;
    let run =
        async |code: &str| run_project(&source, &format!("{common}\n{code}"), inventory).await;
    run(r#"
        const h={module:"inventory",handler:"selected"};
        const t=a.run(a.tasks.create(Task.builder().setDetached(true).setMessage("ask")
            .onBeforeModel(h).onAfterStep(h).onAfterRun(h).build()));
        await t.wait();
        check(t.status==="inputRequired","first step");
        await expectHook("agent","beforeRun");
        await expectHook("agent","beforeStep",1);
        await expectHook("selected","beforeModel",1);
        await expectHook("agent","afterModel",1);
        check(!audit.tryRecv(),"premature completion");
    "#)
    .await?;
    run(r#"
        const [t]=a.tasks.find();
        check(t.status==="inputRequired" && !audit.tryRecv(),"no replay");
        await t.send({message:"north"});
        await t.wait();
        check(t.status==="completed" && t.usage.steps===2,"completed");
        await expectHook("selected","afterStep",1);
        await expectHook("agent","beforeStep",2);
        await expectHook("selected","beforeModel",2);
        await expectHook("agent","afterModel",2);
        await expectHook("selected","afterStep",2);
        await expectHook("selected","afterRun");
        await expectHook("agent","afterRun");
        check(!audit.tryRecv(),"no duplicates");
    "#)
    .await?;
    server.stop().await?;
    run(r#"
        const [t]=a.tasks.find();
        check(t.status==="completed" && !audit.tryRecv(),"terminal history");
    "#)
    .await
}

#[tokio::test]
async fn recovery_validates_hook_bindings_and_skips_interrupted_checks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = with_audit(
        publishing().replace(
            "[agent.context]",
            r#"
[agent.recovery]
volume="journal"
[agent.hooks]
before_run=[{module="inventory",handler="hold",capabilities=["channel"]}]
[agent.task_hooks]
on_cancel=[{module="inventory",handler="cancel",capabilities=["channel"]}]
[agent.context]"#,
        ) + &format!(
            "\n[[volume]]\nid='journal'\npath='{}'\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n",
            dir.path().display()
        ),
    );
    let inventory = Some(
        r#"
        export async function hold(c){
            await Channel.get("audit").send(Message.builder().build());
            await new Promise(()=>{});
        }
        export async function cancel(c) {
            await Channel.get("audit").send(Message.builder().setField(c.id,Bytes.copyFrom(new Uint8Array([1]))).build());
        }
    "#,
    );
    run_project(
        &source,
        r#"
        const draft=Task.builder().setMessage("hi").setDetached(true);
        a.tasks.create(draft.build());
        a.run(a.tasks.create(draft.build()));
        a.tasks.create(draft.onCancel({module:"inventory",handler:"cancel"}).build());
        await Channel.get("audit").recv();
    "#,
        inventory,
    )
    .await?;
    let changed = source.replace(
        "handler=\"cancel\",capabilities=[\"channel\"]",
        "handler='cancel',capabilities=[]",
    );
    run_project(&changed,r#"
        const tasks=a.tasks.find();
        check(tasks.length===3 && tasks.filter(t=>t.status==="created").length===1,"unchanged task");
        check(tasks.filter(t=>t.error?.code==="RECOVERY_FAILED").length===2,"changed and interrupted");
        check(!Channel.get("audit").tryRecv(),"no replay");
    "#,inventory).await?;
    run_project(
        &changed.replace(
            "before_run=[{module=\"inventory\",handler=\"hold\",capabilities=[\"channel\"]}]",
            "",
        ),
        r#"
        check(a.tasks.find().every(t=>t.error?.code==="RECOVERY_FAILED"),"removed guard");
    "#,
        inventory,
    )
    .await
}

#[tokio::test]
async fn recovery_keeps_delegation_and_notifies_only_new_transitions() -> Result<()> {
    let (server, _) = input_handler_server().await?;
    let dir = tempfile::tempdir()?;
    let source = with_audit(
        recovery_tree_source(&server, dir.path()).replace(
            "[agent.context]",
            r#"
[agent.hooks]
before_delegate=[{module="inventory",handler="trace",capabilities=["channel"]}]
after_delegate=[{module="inventory",handler="trace",capabilities=["channel"]}]
[agent.task_hooks]
on_cancel=[{module="inventory",handler="trace",capabilities=["channel"]}]
after_run=[{module="inventory",handler="trace",capabilities=["channel"]}]
[agent.context]"#,
        ) + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n",
    );
    let inventory = Some(
        r#"
        export async function trace(c) {
            if(c.subject!==Access.current().executor.id)throw Error("wrong actor");
            const key=[c.name,c.agent.id,c.task.id].join("-");
            await Channel.get("audit").send(Message.builder().setField(key,Bytes.copyFrom(new Uint8Array([1]))).build());
            if(c.allow)return c.allow();
        }
    "#,
    );
    let common = r#"
        const audit=Channel.get("audit");
        async function expectHook(name,agent){
            const key=[name,agent,t.id].join("-");
            check((await audit.recv()).getField(key),key);
        }
    "#;
    let run =
        async |code: &str| run_project(&source, &format!("{common}\n{code}"), inventory).await;
    run(r#"
        const h={module:"inventory",handler:"trace"};
        const t=a.tasks.create(Task.builder().setMessage("private where").setDetached(true)
            .onCancel(h).onAfterRun(h).build()).delegate(b);
        await t.wait();
        check(t.status==="inputRequired","delegated question");
        await expectHook("beforeDelegate","a");
        await expectHook("afterDelegate","a");
    "#)
    .await?;
    server.stop().await?;
    run(r#"
        const [t]=a.tasks.find();
        check(t.status==="inputRequired" && t.executorId==="b" && !audit.tryRecv(),"no replay");
        await t.cancel();
        await expectHook("onCancel","b");
        await expectHook("afterRun","b");
        check(!audit.tryRecv(),"single cancellation");
    "#)
    .await
}

#[tokio::test]
async fn recovery_tool_hooks_resume_approvals_and_input_with_original_call_id() -> Result<()> {
    let server = stock_server().await?;
    let dir = tempfile::tempdir()?;
    let source = with_audit(
        recovery_waits_source(&server, dir.path())
            .replace("approval='always'", "approval='never'")
            .replace(
                "[[role]]",
                r#"[tool.hooks]
before_tool=[{module="inventory",handler="local",capabilities=["channel"]}]
after_tool=[{module="inventory",handler="local",capabilities=["channel"]}]
[[role]]"#,
            )
            .replace(
                "[agent.context]",
                r#"[agent.limits]
max_concurrent_tasks=1
[agent.hooks]
before_tool=[{module="inventory",handler="agent",capabilities=["channel"]}]
after_tool=[{module="inventory",handler="agent",capabilities=["channel"]}]
[agent.task_hooks]
before_tool=[{module="inventory",handler="selected",capabilities=["channel"]}]
after_tool=[{module="inventory",handler="selected",capabilities=["channel"]}]
[agent.context]"#,
            ),
    );
    let inventory = Some(
        r#"
        export function stock({sku},ctx) {return sku+"-"+ctx.callId;}
        async function trace(c,level) {
            if(c.id!==c.callId+":"+c.name || c.agent.id!=="a" || c.subject!==Access.current().executor.id)
                throw Error("wrong actor");
            const key=[level,c.callId,c.outcome||"check"].join("-");
            if(c.phase==="after" && (c.started!==(c.arguments.sku==="accept") ||
                c.started && c.result!=="accept-"+c.callId ||
                c.tool.id==="request_input" && (c.arguments.question!=="Where?" || c.result!=="north")))
                throw Error("wrong outcome");
            await Channel.get("audit").send(Message.builder().setField(key,Bytes.copyFrom(new Uint8Array([1]))).build());
            if(c.allow && level==="selected" && c.tool.id==="stock")return c.requestApproval("confirm");
        }
        export function local(c){return trace(c,"local");}
        export function agent(c){return trace(c,"agent");}
        export function selected(c){return trace(c,"selected");}
    "#,
    );
    let common = r#"
        const audit=Channel.get("audit");
        const get=key=>a.tasks.find({filter:t=>t.metadata.key===key})[0];
        async function verify(t,outcome) {
            const calls=t.events.find({filter:e=>e.type==="toolCall"});
            check(calls.length===1 && t.usage.toolCalls===1,"single call");
            const levels=calls[0].data.name==="stock"?["local","agent","selected"]:["agent","selected"];
            if(outcome!=="check")levels.reverse();
            for(const level of levels) {
                const key=[level,calls[0].data.callId,outcome].join("-");
                check((await audit.recv()).getField(key),key);
            }

        }
    "#;
    let run =
        async |code: &str| run_project(&source, &format!("{common}\n{code}"), inventory).await;
    run(r#"
        const h={module:"inventory",handler:"selected"};
        for(const key of ["accept","reject","ask"]) {
            const t=a.run(a.tasks.create(Task.builder().setMessage(key).setMetadata({key}).setDetached(true)
                .onBeforeTool(h).onAfterTool(h).build()));
            await t.wait();
            check(t.status===(key==="ask"?"inputRequired":"approvalRequired"),"waiting");
            await verify(t,"check");
        }
    "#).await?;
    run(r#"
        await a.pause();
        await get("accept").approvals.find()[0].approve();
        await get("ask").send({message:"north"});
        check(!audit.tryRecv(),"no replay while paused");
    "#)
    .await?;
    run(r#"
        for(const key of ["accept","ask"])await get(key).wait();
        await get("reject").approvals.find()[0].reject("declined");
        await get("reject").wait();
        await verify(get("accept"),"success");
        await verify(get("ask"),"success");
        await verify(get("reject"),"denied");
        check(!audit.tryRecv(),"no repeated checks");
    "#)
    .await?;
    server.stop().await?;
    Ok(())
}

#[tokio::test]
async fn recovery_tool_hooks_fail_closed_on_lost_response_or_changed_policy() -> Result<()> {
    let server = stock_server().await?;
    let dir = tempfile::tempdir()?;
    let source = with_audit(recovery_waits_source(&server, dir.path()).replace(
        "[[role]]",
        r#"[tool.hooks]
before_tool=[{module="inventory",handler="check"}]
[[role]]"#,
    ));
    let inventory = Some(
        r#"
        export function check(c) {
            if(c.arguments.sku==="cached")return c.respond("memory-only-value");
            return c.allow();
        }
        export function changed(c){return c.deny("blocked");}
        export function stock(){throw Error("unexpected call");}
    "#,
    );
    run_project(&source,r#"
        for(const key of ["cached","normal"]) {
            const t=a.run(a.tasks.create(Task.builder().setMessage(key).setMetadata({key}).setDetached(true).build()));
            await t.wait();
            check(t.status==="approvalRequired","pending");
        }
    "#,inventory).await?;
    server.stop().await?;
    let volume = volume::Volume::open(dir.path(), false)?;
    assert_eq!(volume.list()?.len(), 2);
    for path in volume.list()? {
        assert!(!String::from_utf8(volume.read(&path)?)?.contains("memory-only-value"));
    }
    run_project(
        &source,
        r#"
        const get=key=>a.tasks.find({filter:t=>t.metadata.key===key})[0];
        check(get("cached").error.code==="RECOVERY_FAILED","lost response");
        await a.pause();
        await get("normal").approvals.find()[0].approve();
    "#,
        inventory,
    )
    .await?;
    let changed = source.replace("handler=\"check\"", "handler='changed'");
    assert_ne!(source, changed);
    run_project(
        &changed,
        r#"
        const tasks=a.tasks.find();
        check(tasks.length===2 && tasks.every(t=>t.error?.code==="RECOVERY_FAILED" &&
            !t.events.find({filter:e=>e.type==="toolResult"}).length),"no dispatch");
    "#,
        inventory,
    )
    .await
}

#[tokio::test]
async fn recovery_tool_hooks_do_not_repeat_an_interrupted_check_after_a_decision() -> Result<()> {
    let server = stock_server().await?;
    let dir = tempfile::tempdir()?;
    let source = with_audit(recovery_waits_source(&server, dir.path()).replace(
        "[[role]]",
        r#"[tool.hooks]
before_tool=[{module="inventory",handler="check",capabilities=["channel"]}]
[[role]]"#,
    ));
    let inventory = Some(
        r#"
        export async function check(c) {
            if(c.arguments.sku==="other") {
                await Channel.get("audit").send(Message.builder().build());
                await new Promise(()=>{});
            }
            return c.allow();
        }
        export function stock(){throw Error("unexpected call");}
    "#,
    );
    run_project(
        &source,
        r#"
        const t=a.run(a.tasks.create(Task.builder().setMessage("pair").setDetached(true).build()));
        await t.wait();
        await t.approvals.find()[0].reject("skip first");
        await Channel.get("audit").recv();
    "#,
        inventory,
    )
    .await?;
    server.stop().await?;
    run_project(&source,r#"
        const [t]=a.tasks.find();
        check(t.status==="failed" && t.error.code==="RECOVERY_FAILED" && !Channel.get("audit").tryRecv(),"no replay");
    "#,inventory).await
}

fn recovery_lifecycle_source(source: String) -> String {
    with_audit(
        source
            .replace(
                "[[role.model]]",
                "[[role.channel]]\nid='gate'\nactions=['send','recv']\n[[role.model]]",
            )
            .replace(
                "[agent.context]",
                r#"[agent.hooks]
before_start=[{module="inventory",handler="hook",capabilities=["channel"]}]
after_ready=[{module="inventory",handler="hook",capabilities=["channel"]}]
before_fork=[{module="inventory",handler="hook",capabilities=["channel"]}]
after_fork=[{module="inventory",handler="hook",capabilities=["channel"]}]
after_dispose=[{module="inventory",handler="hook",capabilities=["channel"]}]
[agent.context]"#,
            )
            + "\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n[[channel]]\nid='gate'\ncapacity=1\npublish=true\n",
    )
}

async fn run_lifecycle(source: &str, code: &str) -> Result<()> {
    let common = r#"
        const audit=Channel.get("audit"), gate=Channel.get("gate");
        async function expectMark(id,name) {
            const key=id+"-"+name;
            check((await audit.recv()).getField(key),key);
        }
        async function decide(deny=false) {
            const message=Message.builder();
            if(deny)message.setField("deny",Bytes.copyFrom(new Uint8Array([1])));
            await gate.send(message.build());
        }
        async function admit(id) {
            await expectMark(id,"beforeFork");
            await decide();
            await expectMark(id,"afterFork");
            await expectMark(id,"beforeStart");
            await decide();
            await expectMark(id,"afterReady");
        }
        await expectMark("a","beforeStart");
        await expectMark("a","afterReady");
        const request=Task.builder().setDetached(true).setMessage("private where").build();
    "#;
    run_project(source,&format!("{common}\n{code}"),Some(r#"
        export async function hook(c) {
            if(c.name==="afterDispose" && c.reason!=="dispose")return;
            const key=(c.child?.id || c.agent.id)+"-"+c.name;
            await Channel.get("audit").send(Message.builder().setField(key,Bytes.copyFrom(new Uint8Array([1]))).build());
            if(c.name==="beforeFork" || c.name==="beforeStart" && c.agent.temporary) {
                if((await Channel.get("gate").recv()).getField("deny"))return c.deny("blocked");
                return c.allow();
            }
        }
    "#)).await
}

#[tokio::test]
async fn recovery_lifecycle_starts_shared_forks_in_parent_order() -> Result<()> {
    let (server, _) = input_handler_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_lifecycle_source(recovery_tree_source(&server, dir.path()));
    let run = async |code: &str| run_lifecycle(&source, code).await;
    run(r#"
        const parent=a.fork();
        await admit(parent.id);
        const first=a.tasks.create(request).delegate(parent);
        await first.wait();
        check(first.status==="inputRequired","first question");
        const worker=parent.fork();
        await admit(worker.id);
        const own=worker.run(worker.tasks.create(request));
        await own.wait();
        check(own.status==="inputRequired","worker question");
        await worker.pause();
        const second=parent.tasks.create(request).delegate(worker);
        await second.pause();
    "#)
    .await?;
    run(r#"
        const [first]=a.tasks.find();
        const id=first.executorId;
        await expectMark(id,"beforeFork");
        check(!a.children.find().length && !audit.tryRecv(),"hidden until accepted");
        await decide();
        await expectMark(id,"afterFork");
        await expectMark(id,"beforeStart");
        const parent=a.children.get(id);
        const [second]=parent.tasks.find();
        check(!parent.children.find().length && !audit.tryRecv(),"worker waits for parent");
        await first.send({message:"here"});
        check(first.status==="submitted" && second.status==="paused","waiting for start");
        await decide();
        await expectMark(id,"afterReady");
        await admit(second.executorId);
        const worker=parent.children.get(second.executorId);
        const [own]=worker.tasks.find();
        await own.send({message:"here"});
        for(const t of [own,first]) {
            await t.wait({timeout:2000});
            check(t.status==="completed" && t.usage.steps===2,"continued once");
        }
        await second.cancel();
        await worker.dispose();
        await expectMark(worker.id,"afterDispose");
        await parent.dispose();
        await expectMark(parent.id,"afterDispose");
        check(!audit.tryRecv(),"one activation per agent");
    "#)
    .await?;
    server.stop().await?;
    run(r#"
        check(!a.children.find().length && a.tasks.find()[0].status==="completed" && !audit.tryRecv(),"history only");
    "#).await
}

#[tokio::test]
async fn recovery_lifecycle_denied_owner_cannot_dispatch_to_another_executor() -> Result<()> {
    let (server, _) = input_handler_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_lifecycle_source(recovery_builder_source(
        &delegated_input(&server),
        dir.path(),
    ))
    .replace("max_queue_size=1", "max_queue_size=3");
    let build = r#"
        const helper=Agent.builder().from(a).setId("helper").setRecoveryVolume("journal").build();
        await expectMark(helper.id,"beforeStart");
    "#;
    let run = async |code: &str| run_lifecycle(&source, &format!("{build}\n{code}")).await;
    run(r#"
        await decide();
        await expectMark(helper.id,"afterReady");
        const waiting=helper.run(helper.tasks.create(request));
        await waiting.wait();
        check(waiting.status==="inputRequired","waiting");
        await b.pause();
        const delegated=helper.tasks.create(request).delegate(b);
        check(delegated.status==="submitted","queued");
        await Volume.get("signal").get("done").write(new Uint8Array([1]));
        await new Promise(()=>{});
    "#)
    .await?;
    run(r#"
        const tasks=helper.tasks.find();
        const unrelated=b.run(b.tasks.create(request));
        await unrelated.wait({timeout:2000});
        check(unrelated.status==="inputRequired" && b.stats.queued===1 &&
            tasks.some(t=>t.executorId==="b" && !t.startedAt),"owner gate is local");
        await decide(true);
        const delegated=tasks.find(t=>t.executorId==="b");
        await delegated.wait({timeout:2000});
        check(tasks.length===2 && tasks.every(t=>t.status==="rejected" && t.error.code==="AGENT_START_DENIED"),"owner rejected");
        check(unrelated.status==="inputRequired" && !b.stats.queued && !audit.tryRecv(),"no collateral rejection");
        await unrelated.cancel();
        await helper.dispose();
        await expectMark(helper.id,"afterDispose");
    "#).await?;
    server.stop().await?;
    run(r#"
        await decide();
        await expectMark(helper.id,"afterReady");
        check(helper.tasks.find().every(t=>t.status==="rejected"),"durable denial");
    "#)
    .await
}

#[tokio::test]
async fn recovery_lifecycle_rejects_pending_descendants_and_releases_capacity() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = recovery_lifecycle_source(
        delegation().replace(
            "[agent.context]",
            "[agent.recovery]\nvolume='journal'\n[agent.context]",
        ) + &format!(
            "\n[[volume]]\nid='journal'\npath='{}'\n[runtime]\nmax_temporary_agents=2\n",
            dir.path().display()
        ),
    );
    let run = async |code: &str| run_lifecycle(&source, code).await;
    run(r#"
        const child=a.fork();
        await child.pause();
        const first=a.tasks.create(request).delegate(child);
        await first.pause();
        await admit(child.id);
        const worker=child.fork();
        await worker.pause();
        const second=worker.run(worker.tasks.create(request));
        await second.pause();
        await admit(worker.id);
    "#)
    .await?;
    run(r#"
        const [first]=a.tasks.find();
        await expectMark(first.executorId,"beforeFork");
        await decide(true);
        await expectMark(first.executorId,"afterFork");
        check(first.status==="rejected" && first.error.code==="FORK_ACCESS_DENIED" &&
            !a.children.find().length && !audit.tryRecv(),"fork denied");
        const x=Agent.builder().setModel("chat").build();
        const y=Agent.builder().setModel("chat").build();
        await x.dispose();
        await y.dispose();
    "#)
    .await?;
    let volume = volume::Volume::open(dir.path(), false)?;
    assert_eq!(volume.list()?.len(), 2);
    for path in volume.list()? {
        let saved: serde_json::Value = serde_json::from_slice(&volume.read(&path)?)?;
        let events = saved["lineage"][0]["events"].as_array().unwrap();
        let event: agent::Event = serde_json::from_value(events[events.len() - 2].clone())?;
        assert_eq!(event.data["error"]["code"], "FORK_ACCESS_DENIED");
    }
    run(r#"
        check(!a.children.find().length && a.tasks.find()[0].status==="rejected" && !audit.tryRecv(),"no retry");
    "#).await
}

#[tokio::test]
async fn recovery_lifecycle_configured_start_denial_preserves_work_without_cancel_notice()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = publishing()
        .replace(
            "[[role.model]]",
            "[[role.volume]]\nid='journal'\nactions=['write']\n[[role.model]]",
        )
        .replace(
            "[agent.context]",
            r#"[agent.recovery]
volume="journal"
[agent.hooks]
before_start=[{module="inventory",handler="start"}]
on_cancel=[{module="inventory",handler="cancel",capabilities=["volume"]}]
[agent.context]"#,
        )
        + &format!(
            "\n[[volume]]\nid='journal'\npath='{}'\n[[module]]\nname='inventory'\nentrypoint='inventory.js'\n",
            dir.path().display()
        );
    let policy = r#"
        export function start(c){ return c.allow(); }
        export async function cancel(c) {
            await Volume.get("journal").get("canceled").write(new Uint8Array([1]));
        }
    "#;
    run_project(
        &source,
        r#"
        await a.pause();
        const t=a.run(a.tasks.create(Task.builder().setDetached(true).setMessage("held").build()));
        await t.pause();
    "#,
        Some(policy),
    )
    .await?;
    let denied = policy.replace("c.allow()", "c.deny('blocked')");
    let err = run_project(&source, "throw Error('unexpected launch')", Some(&denied))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("AGENT_START_DENIED"));
    assert!(!dir.path().join("canceled").exists());
    run_project(
        &source,
        r#"
        const [t]=a.tasks.find();
        check(t.status==="paused" && !t.startedAt,"preserved");
        await t.cancel();
    "#,
        Some(policy),
    )
    .await
}

#[tokio::test]
async fn recovery_mcp_checks_binding_and_contract_before_approved_calls() -> Result<()> {
    use http::{Router, Server, routing::post};
    use serde_json::{Value, json};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let changed = Arc::new(AtomicBool::new(false));
    let schema = changed.clone();
    let (tx, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let route = post(move |body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let method = request["method"].as_str().unwrap();
        tx.send(method.to_owned()).unwrap();
        let result = if method == "tools/list" {
            json!({"resultType":"complete","tools":[{"name":"lookup",
                "description":"private-remote-description","inputSchema":{"type":"object"},
                "outputSchema":{"type":"object","title":if schema.load(Ordering::SeqCst) {"changed"} else {"original"}}}]})
        } else {
            assert_eq!(request["params"]["name"], "lookup");
            json!({"resultType":"complete","structuredContent":request["params"]["arguments"]})
        };
        (
            [("content-type", "application/json")],
            json!({"jsonrpc":"2.0","id":request["id"],"result":result}).to_string(),
        )
    });
    let remote = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/private-mcp", route),
        Default::default(),
    )
    .await?;
    let server = stock_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_waits_source(&server,dir.path()).replace(
        concat!("module='inventory'\nhandler='stock'\napproval='always'\ncontext=['call_id']\ninput_schema='",env!("CARGO_MANIFEST_DIR"),"/tests/fixtures/schemas/object.json'"),
        &format!("approval='always'\nmcp={{url='http://{}/private-mcp',tool='lookup'}}",remote.local_addr())
    );
    let run = async |code: &str| run_project(&source, code, Some("")).await;
    run(r#"
        for(const key of ["pair","other"]){
            const t=a.run(a.tasks.create(Task.builder().setDetached(true).setMetadata({key}).setMessage(key).build()));
            await t.wait();
            check(t.status==="approvalRequired","first approval");
        }
    "#).await?;
    assert_eq!(requests.try_recv()?, "tools/list");
    let volume = volume::Volume::open(dir.path(), false)?;
    for path in volume.list()? {
        let saved = String::from_utf8(volume.read(&path)?.to_vec())?;
        assert!(!saved.contains("private-mcp") && !saved.contains("private-remote-description"));
    }
    run(r#"
        await a.pause();
        const [pair]=a.tasks.find({filter:t=>t.metadata.key==="pair"});
        await pair.approvals.find()[0].approve();
        check(pair.status==="submitted","queued decision");
    "#)
    .await?;
    assert!(requests.try_recv().is_err());
    run(r#"
        const [pair]=a.tasks.find({filter:t=>t.metadata.key==="pair"});
        await pair.wait();
        const [first,second]=pair.approvals.find();
        const [event]=pair.events.find({filter:e=>e.type==="toolResult"});
        check(pair.status==="approvalRequired" && second.arguments.sku==="other" &&
            event.data.callId===first.callId && event.data.result.sku==="pair","one confirmed result");
    "#).await?;
    assert_eq!(requests.try_recv()?, "tools/list");
    assert_eq!(requests.try_recv()?, "tools/call");
    changed.store(true, Ordering::SeqCst);
    run(r#"
        const [pair]=a.tasks.find({filter:t=>t.metadata.key==="pair"});
        await pair.approvals.find()[1].approve();
        await pair.wait();
        check(pair.error.code==="RECOVERY_FAILED" && pair.events.find({filter:e=>e.type==="toolResult"}).length===1,"schema changed");
    "#).await?;
    assert_eq!(requests.try_recv()?, "tools/list");
    run_project(
        &source.replace("tool='lookup'", "tool='replacement'"),
        r#"
        const [t]=a.tasks.find({filter:t=>t.metadata.key==="other"});
        check(t.status==="failed" && t.error.code==="RECOVERY_FAILED","binding changed");
    "#,
        Some(""),
    )
    .await?;
    assert!(requests.try_recv().is_err());
    remote.stop().await?;
    server.stop().await?;
    Ok(())
}

#[tokio::test]
async fn task_retention_ttl_preserves_open_trees_and_context_artifacts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = persistent_artifacts(dir.path()).replace(
        "[agent.context]",
        "[agent.tasks]\nttl='50ms'\n[agent.recovery]\nvolume='data'\n[agent.context]",
    );
    run_with(
        &source,
        r#"
        const ctx=a.contexts.create(Context.builder().build());
        const request=Task.builder().setDetached(true).setMessage("check").build();
        const old=ctx.tasks.create(request);
        await old.artifacts.create(Artifact.builder().setName("x").setData("ABC").build());
        await old.cancel();
        const root=ctx.tasks.create(request);
        const child=root.subtasks.create(request);
        await child.cancel();
        for(let i=0;i<50 && ctx.tasks.find().length>1;i++){
            try{await root.wait({timeout:50});}catch(e){if(e.code!=="TASK_WAIT_TIMEOUT")throw e;}
        }
        check(ctx.tasks.find().length===1 && a.tasks.find().length===2,"expired only");
        expect(ReferenceError,()=>a.tasks.get(old.id));
        check(root.subtasks.get(child.id).parent.id===root.id,"open tree");
        check(await ctx.artifacts.get("x").text()==="ABC","context artifact");
    "#,
    )
    .await?;
    let files = || -> Result<usize> {
        Ok(volume::Volume::open(dir.path(), false)?
            .list()?
            .iter()
            .filter(|p| p.starts_with("recovery/"))
            .count())
    };
    assert_eq!(files()?, 2);
    run_with(
        &source,
        r#"
        const [root]=a.tasks.find({filter:t=>!t.parentId});
        check(root.subtasks.find()[0].status==="canceled","closed child restored");
        await root.cancel();
    "#,
    )
    .await?;
    tokio::time::sleep(std::time::Duration::from_millis(70)).await;
    run_with(&source,r#"
        check(!a.tasks.find().length,"closed tree removed");
        const [ctx]=a.contexts.find({filter:c=>c.artifacts.find().length>0});
        check(!ctx.tasks.find().length && await ctx.artifacts.get("x").text()==="ABC","surviving version");
    "#).await?;
    assert_eq!(files()?, 0);
    run_with(
        &source,
        r#"
        check(!a.tasks.find().length && a.contexts.find().length===1,"no restored ancestors");
    "#,
    )
    .await
}

#[tokio::test]
async fn task_retention_limits_each_owner_and_keeps_a_whole_boundary_tree() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = recovery_builder_source(
        &publishing()
            .replace("\"emit\",\"manage\"", "\"emit\",\"manage\",\"fork\"")
            .replace(
                "[agent.context]",
                "[agent.recovery]\nvolume='journal'\n[agent.context]",
            ),
        dir.path(),
    );
    let build = r#"
        const helper=Agent.builder().from(a).setId("helper").setRecoveryVolume("journal").build();
        const request=key=>Task.builder().setDetached(true).setMessage(key).setMetadata({key}).build();
    "#;
    let run = async |policy: &str, code: &str| {
        run_with(
            &source.replace("[agent.context]", policy),
            &format!("{build}\n{code}"),
        )
        .await
    };
    run(
        "[agent.context]",
        r#"
        for(const owner of [a,helper]){
            const old=owner.tasks.create(request("old"));
            await old.cancel();
        }
    "#,
    )
    .await?;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    run(
        "[agent.context]",
        r#"
        for(const owner of [a,helper]){
            const root=owner.tasks.create(request("latest"));
            root.subtasks.create(request("child"));
            await root.cancel();
            owner.tasks.create(request("draft"));
            check(owner.tasks.find().length===4,"retention disabled");
        }
        // Stop the runtime before this instance exits and cancels its builder's draft.
        await Volume.get("signal").get("done").write(new Uint8Array([1]));
        await new Promise(()=>{});
    "#,
    )
    .await?;
    run("[agent.tasks]\nmax_count=1\n[agent.context]",r#"
        for(const owner of [a,helper]){
            const tasks=owner.tasks.find();
            const root=tasks.find(t=>t.metadata.key==="latest");
            check(tasks.length===3 && !tasks.some(t=>t.metadata.key==="old"),"separate budgets");
            check(root.subtasks.find()[0].parent.id===root.id && tasks.some(t=>t.status==="created"),"whole tree and draft");
        }
    "#).await?;
    assert_eq!(volume::Volume::open(dir.path(), false)?.list()?.len(), 6);
    Ok(())
}

#[tokio::test]
async fn task_retention_cleans_disposed_forks_and_memory_only_tasks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = publishing()
        .replace("\"emit\",\"manage\"", "\"emit\",\"manage\",\"fork\"")
        .replace(
            "[agent.context]",
            "[agent.tasks]\nttl='50ms'\n[agent.recovery]\nvolume='journal'\n[agent.context]",
        )
        + &format!(
            "\n[[volume]]\nid='journal'\npath='{}'\n",
            dir.path().display()
        );
    run_with(
        &source,
        r#"
        const child=a.fork();
        const local=Agent.builder().from(a).build();
        const request=Task.builder().setMessage("check").build();
        for(const owner of [child, local]){
            const t=owner.tasks.create(request);
            await t.cancel();
        }
        await child.dispose();
        const pending=local.tasks.create(request);
        for(let i=0;i<50 && local.tasks.find().length>1;i++){
            try{await pending.wait({timeout:50});}catch(e){if(e.code!=="TASK_WAIT_TIMEOUT")throw e;}
        }
        check(local.tasks.find().length===1 && pending.status==="created","in-memory retention");
    "#,
    )
    .await?;
    assert!(volume::Volume::open(dir.path(), false)?.list()?.is_empty());
    Ok(())
}

async fn check_task_storage(source: &str, persistent: bool) -> Result<()> {
    let source = source.replace(
        "[agent.context]",
        "[agent.artifacts]
volume='journal'
persist=true
[agent.context]",
    );
    let inventory = Some("export function stock(){}");
    let inspect = r#"
        const [t]=a.tasks.find();
        const ctx=a.contexts.get(t.contextId);
        const [m]=ctx.tasks.get(t.id).messages.find();
        check(t.status==="canceled" && t.messages.get(m.id).content==="Hello","message");
        check(await ctx.artifacts.get("note").text()==="abc","artifact");
        expect(ReferenceError,()=>b.tasks.get(t.id));
        expect(AccessDeniedError,()=>b.tasks.create(Task.builder().setMessage("Hello").build()));
    "#;
    let create = r#"
        const task=a.tasks.create(Task.builder().setMessage("Hello").build());
        await task.artifacts.create(Artifact.builder().setName("note").setData("abc").build());
        await task.cancel();
    "#;
    run_project(
        &source,
        &format!(
            "{create}
{inspect}"
        ),
        inventory,
    )
    .await?;
    if persistent {
        run_project(&source, inspect, inventory).await?;
    }
    Ok(())
}

#[tokio::test]
async fn memory_and_volume_share_task_storage_contract() -> Result<()> {
    for persistent in [false, true] {
        let dir = tempfile::tempdir()?;
        let mut source = publishing()
            + &format!(
                "
[[volume]]
id='journal'
path='{}'
",
                dir.path().display()
            );
        if persistent {
            source = source.replace(
                "[agent.context]",
                "[agent.recovery]
volume='journal'
[agent.context]",
            );
        }
        check_task_storage(&source, persistent).await?;
    }
    Ok(())
}

async fn recovery_database_fixture() -> Result<(
    database::surrealdb::Surreal<database::surrealdb::engine::any::Any>,
    String,
    String,
)> {
    use database::surrealdb::{engine::any, opt::auth::Root};
    let port: u16 = std::env::var("SPORE_DB_TEST_PORT")?.parse()?;
    let endpoint = format!("ws://127.0.0.1:{port}");
    let admin = any::connect(&endpoint).await?;
    admin
        .signin(Root {
            username: "root".into(),
            password: std::env::var("SPORE_DB_TEST_PASSWORD")?,
        })
        .await?;
    let db_name = format!("recovery_{}", uuid::Uuid::new_v4().simple());
    let password = uuid::Uuid::parse_str(&std::env::var("SPORE_DB_TEST_EDITOR_PASSWORD")?)?;
    // Concurrent first use of the shared namespace can conflict even with IF NOT EXISTS.
    static SETUP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _setup = SETUP.lock().await;
    admin.use_ns("spore_recovery_test").use_db(&db_name).await?;
    admin.query(format!("DEFINE NAMESPACE IF NOT EXISTS spore_recovery_test;
        DEFINE DATABASE IF NOT EXISTS {db_name}; DEFINE USER probe ON DATABASE PASSWORD '{password}' ROLES EDITOR"))
        .await?.check()?;

    Ok((
        admin,
        format!(
            r#"
endpoint="{endpoint}"
namespace="spore_recovery_test"
database="{db_name}"
username="${{SPORE_DB_TEST_USER}}"
password="${{SPORE_DB_TEST_EDITOR_PASSWORD}}"
"#
        ),
        db_name,
    ))
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB with SPORE_DB_TEST_PORT, SPORE_DB_TEST_PASSWORD, SPORE_DB_TEST_USER=probe and SPORE_DB_TEST_EDITOR_PASSWORD (UUID)"]
async fn recovery_database_restores_approvals_and_keeps_builder_storage_private() -> Result<()> {
    let (admin, connection, db_name) = recovery_database_fixture().await?;
    let server = stock_server().await?;
    let dir = tempfile::tempdir()?;
    let source = recovery_waits_source(&server,dir.path())
        .replace("volume='journal'", "database='history'")
        .replace(r#"capabilities=["agent","volume"]"#, r#"capabilities=["agent","volume","database"]"#)
        .replace("[[instance.scheduler]]", "[[instance.access.database]]\nid='history'\nactions=['read','write','manage']\n[[instance.scheduler]]")
        .replace("\"emit\",\"manage\"", "\"fork\",\"emit\",\"manage\"")
        + &format!(r#"
[[database]]
id="history"
mode="external"
{connection}
"#);
    for restricted in [
        source.replace(r#","database"]"#, "]"),
        source.replace(
            "actions=['read','write','manage']",
            "actions=['read','write']",
        ),
    ] {
        run_project(&restricted, r#"
            expect(AccessDeniedError,()=>Agent.builder().from(a).setId("helper").setRecoveryDatabase("history").build());
        "#, Some("export function stock(){}")).await?;
    }
    let common = r#"
        const helper=Agent.builder().from(a).setId("helper").setRecoveryDatabase("history").build();
        const draft=key=>Task.builder().setDetached(true).setMessage(key).build();
    "#;
    let run = async |source: &str, code: &str| {
        run_project(
            source,
            &format!("{common}\n{code}"),
            Some("export function stock({sku}){return sku+' OK';}"),
        )
        .await
    };
    run(
        &source,
        r#"
        const t=a.run(a.tasks.create(draft("stock")));
        await t.wait();
        check(t.status==="approvalRequired","waiting");
        await helper.tasks.create(draft("private")).cancel();
    "#,
    )
    .await?;
    run(&source,r#"
        const [t]=a.tasks.find();
        check(t.status==="approvalRequired" && a.tasks.find().length===1,"restored");
        check(helper.tasks.find().length===1 && helper.tasks.find()[0].status==="canceled","separate namespace");
        await t.approvals.find()[0].approve();
        await t.wait();
        check(t.status==="completed" && t.result.message.content==="stock OK","completed");
    "#).await?;
    server.stop().await?;
    run(
        &source,
        r#"
        const [t]=a.tasks.find();
        check(t.status==="completed" && t.result.message.content==="stock OK" &&
            t.events.find({filter:e=>e.type==="toolResult"}).length===1,"terminal result");
    "#,
    )
    .await?;
    run(
        &source.replace(
            "[agent.context]",
            "[agent.tasks]\nttl='1ms'\n[agent.context]",
        ),
        r#"
        check(!a.tasks.find().length && !helper.tasks.find().length,"removed");
    "#,
    )
    .await?;
    run(
        &source,
        r#"check(!a.tasks.find().length && !helper.tasks.find().length,"permanent removal");"#,
    )
    .await?;
    check_task_storage(&source, true).await?;
    admin
        .query("UPDATE spore_agent_checkpoint SET payload = 'invalid'")
        .await?
        .check()?;
    let error = run(&source, "").await.unwrap_err();
    assert!(
        format!("{error:#}").contains("invalid recovery fields"),
        "{error:#}"
    );
    admin.query("DELETE spore_agent_checkpoint; DEFINE FIELD payload ON spore_agent_checkpoint TYPE string").await?.check()?;
    run(&source, r#"
        try {a.tasks.create(draft("private content"));throw Error("accepted without journal");}
        catch(e){if(e.code!=="RECOVERY_WRITE_FAILED" || String(e).includes("private content"))throw e;}
        check(!a.tasks.find().length && !a.contexts.find().length,"rollback registration");
    "#).await?;
    admin
        .query(format!("REMOVE DATABASE {db_name}"))
        .await?
        .check()?;
    Ok(())
}

#[tokio::test]
async fn scratch_memory_is_shared_only_by_handle_and_released_per_task() -> Result<()> {
    let source = delegation().replace("\"agent\",\"volume\"", "\"agent\",\"volume\",\"memory\"");
    run_with(&source,r#"
        const builder=Memory.builder().setId("scratch").setMaxEntries(2);
        const first=builder.build(), second=builder.build();
        check(first instanceof Memory && Object.isFrozen(first),"handle");
        expect(ReferenceError,()=>Memory.get("scratch"));
        expect(TypeError,()=>Memory.builder().build());
        expect(TypeError,()=>Memory.builder().setId("*"));
        for(const n of [0,-1,2.4,"2"])expect(TypeError,()=>builder.setMaxEntries(n));
        expect(TypeError,()=>Task.builder().setMemory({id:"scratch"}));
        const add=(m,text)=>m.entries.create(MemoryEntry.builder().setContent(text).setKey("k").build());
        const item=await add(first,"original");
        const copy=await first.clone();
        const restored=await (await copy.entries.get(item.id).update("trial")).versions.find()[0].restore();
        check(restored.content==="original" && restored.version===3,"restore");
        const draft=Task.builder().setMessage("check").setMemory(first);
        const request=draft.build();
        draft.setMemory(second);
        const root=a.tasks.create(Task.builder().setMessage("root").build());
        const left=root.subtasks.create(request), shared=root.subtasks.create(request);
        const right=root.subtasks.create(draft.build());
        const open=t=>t.memory.get("scratch");
        expect(ReferenceError,()=>open(root));
        const notes=open(a.tasks.get(left.id));
        check(notes.scope==="local" && notes.access==="read-write","scope");
        expect(TypeError,()=>Task.builder().setMemory(notes));
        check(open(right).entries.find().length===0,"sibling isolation");
        const v=await notes.entries.get(item.id).update("revised");
        check(open(shared).entries.get(item.id).content==="revised" && v.version===2,"shared");
        check(copy.entries.get(item.id).content==="original","independent snapshot");
        check((await first.entries.find({query:"VISED",key:"k"}))[0].id===item.id,"lookup");
        const next=await add(notes,"next");
        await v.pin();
        check(item.pinned && open(shared).entries.get(v.id).pinned,"all versions pinned");
        try {await v.delete();throw Error("deleted pinned");} catch(e){if(e.code!=="MEMORY_ENTRY_PINNED")throw e;}
        await v.unpin();
        check(!item.pinned,"unpinned");
        await next.relate(v,{type:"supersedes"});
        check((await notes.entries.find({relatedTo:next.id}))[0].id===v.id,"graph");
        for(const [op,code] of [
            [()=>add(notes,"excess"),"MEMORY_ENTRY_LIMIT"],
            [()=>item.update("old"),"MEMORY_VERSION_CONFLICT"],
            [()=>v.relate(next,{type:"supersedes"}),"MEMORY_RELATION_CYCLE"],
            [()=>notes.entries.find({query:"x",mode:"vector"}),"MEMORY_SEARCH_UNAVAILABLE"]
        ]) {
            try {await op();throw Error("accepted "+code);}catch(e){if(e.code!==code)throw e;}
        }
        const snapshot=await notes.clone();
        check(snapshot.relations.find().length===1,"snapshot graph");
        const child=a.fork();
        await child.pause();
        left.delegate(child);
        check(open(left).entries.get(item.id).version===2,"delegated");
        await left.cancel();
        expect(ReferenceError,()=>open(left));
        expect(AccessDeniedError,()=>v.content);
        expect(AccessDeniedError,()=>notes.entries.find());
        check(open(shared).entries.get(item.id).versions.find().length===2,"other binding survives");
        await open(shared).entries.get(next.id).delete();
        check(first.relations.find().length===0 && (await add(first,null)).content===null,"slot reused");
        await root.cancel();
        expect(ReferenceError,()=>open(shared));
        check(first.entries.find().length===2 && snapshot.relations.find().length===1,"standalone survives");
    "#).await
}

#[tokio::test]
async fn scratch_memory_cannot_be_attached_to_remote_agents() -> Result<()> {
    let source = remote_source("127.0.0.1:1".parse()?)
        .replace("\"agent\",\"volume\"", "\"agent\",\"volume\",\"memory\"");
    run_with(
        &source,
        r#"
        const notes=Memory.builder().setId("scratch").build();
        const request=Task.builder().setMessage("test").setMemory(notes).build();
        expect(AccessDeniedError,()=>b.tasks.create(request));
        const task=a.tasks.create(request);
        expect(AccessDeniedError,()=>task.delegate(b));
        check(task.status==="created" && b.tasks.find().length===0,"no A2A dispatch");
        await task.cancel();
    "#,
    )
    .await
}

#[tokio::test]
async fn scratch_memory_tools_require_explicit_grants_and_binding_without_database() -> Result<()> {
    use http::{Router, Server, routing::post};
    use serde_json::{Value, json};
    let route = post(|body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let m = request["messages"].as_array().unwrap();
        let done = r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"done"}}]}"#;
        if m[1]["content"] == "unbound" {
            assert!(request.get("tools").is_none());
            return done.to_owned();
        }
        let tools = request["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 2);
        for tool in tools {
            assert_eq!(
                tool["function"]["parameters"]["properties"]["memory"]["enum"],
                json!(["scratch"])
            );
        }
        let result =
            |i: usize| serde_json::from_str::<Value>(m[i]["content"].as_str().unwrap()).unwrap();
        let (name, args) = match m.len() {
            2 => (
                "memory_save",
                json!({"memory":"scratch","content":"scratch-body"}),
            ),
            4 => {
                let saved = result(3);
                assert_eq!(saved["version"], 1, "{saved}");
                ("memory_get", json!({"memory":"scratch","id":saved["id"]}))
            }
            6 => {
                assert_eq!(result(5)["content"], "scratch-body");
                return done.to_owned();
            }
            _ => panic!("unexpected model turn"),
        };
        json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":null,
            "tool_calls":[{"id":name,"type":"function","function":{"name":name,"arguments":args.to_string()}}]}}]}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let source=publishing().replace("\"agent\",\"volume\"","\"agent\",\"volume\",\"memory\"")
        .replace("https://example.invalid",&format!("http://{}",server.local_addr()))
        .replace("tools=[\"stock\"]","tools=['memory_save','memory_get','memory_delete']")
        .replace("[[role.tool]]","[[role.tool]]\nid='memory_save'\nactions=['view','call']\n[[role.tool]]\nid='memory_get'\nactions=['view','call']\n[[role.tool]]");
    let result=run_with(&source,r#"
        const notes=Memory.builder().setId("scratch").build();
        const t=a.tasks.create(Task.builder().setMessage("bound").setMemory(notes).build());
        await a.run(t).wait();
        check(t.status==="completed" && notes.entries.find()[0].content==="scratch-body","tool "+t.error?.code);
        check(!JSON.stringify(t.events.find().map(e=>e.data)).includes("scratch-body"),"journal");
        expect(ReferenceError,()=>t.memory.get("scratch"));
        const other=a.tasks.create(Task.builder().setMessage("unbound").build());
        await a.run(other).wait();
        check(other.status==="completed","unbound");
    "#).await;
    server.stop().await?;
    result
}
