use super::*;
use crate::agents::requests::{Command, Request};
use tokio::sync::mpsc;

const PROJECT: &str = r#"
        [access]
        mode="strict"
        [[model]]
        id="chat"
        engine="openai-chat"
        model="Qwen"
        base_url="https://example.invalid/v1/"
        [[agent]]
        id="a"
        model="chat"
        instruction="Test"
        [[agent.access.model]]
        id="chat"
        actions=["run"]
        [[module]]
        name="app"
        entrypoint="app.js"
        [[instance]]
        id="app"
        module="app"
        [[instance.access.agent]]
        id="a"
        actions=["view","run","manage"]
    "#;

type Call = (String, ExecutionContext, oneshot::Sender<()>);

type Agents =
    std::sync::Arc<std::collections::BTreeMap<String, std::sync::Arc<crate::agents::Agent>>>;

fn register_agents(ctx: &mut Context, agents: Agents, delegated: ExecutionContext) -> Result<()> {
    let mut resources = bindings::Resources::default();
    resources.agents.agents = agents;
    ctx.insert_data(bindings::Execution(delegated));
    let js = toml::from_str("capabilities=['agent']")?;
    bindings::register(
        ctx,
        &Default::default(),
        bindings::ChannelAccess {
            id: crate::InstanceId::next(),
            channels: Default::default(),
        },
        resources,
        &js,
    )
    .map_err(|e| e.into_erased(ctx))?;
    Ok(())
}

async fn peer(
    call: oneshot::Receiver<Call>,
    tx: mpsc::Sender<Request>,
    access: crate::access::Access,
    revoke: bool,
    agents: Agents,
) -> Result<()> {
    let (id, caller, done) = call.await?;
    let independent = ExecutionContext::root(access.clone());
    let mut delegated = caller.child(None);
    delegated.access = caller.access.delegate(&access);
    let mut ex = script(
        r#"
        const agent = Agent.get("a");
        const tasks = agent.tasks;
        const task = tasks.get(id);
        if (!(task instanceof Task) || task.status !== "created") throw Error("missing original task");
        const found = tasks.find({filter: t => t.id === id && tasks.get(t.id).status === "created"});
        if (found.length !== 1) throw Error("nested lookup");
        const dialog = agent.contexts.get(task.contextId);
        if (dialog.tasks.get(id).id !== id) throw Error("wrong context");
        const children = task.subtasks.find();
        if (children.length !== 1 || children[0].parent.id !== id ||
            task.subtasks.get(children[0].id).parentId !== id) throw Error("wrong child");
        try { task.subtasks.get(id); throw Error("scope leak"); }
        catch(e) { if (!(e instanceof ReferenceError)) throw e; }
        try { task.emit("progress", 1); throw Error("emit should be denied"); }
        catch(e) { if (!(e instanceof AccessDeniedError)) throw e; }
        try { await task.send({message:"denied"}); throw Error("send should be denied"); }
        catch(e) { if (!(e instanceof AccessDeniedError)) throw e; }
        const other = agent.contexts.create(Context.builder().setConcurrency("parallel").build());
        if (other.concurrency !== "parallel") throw Error("wrong concurrency");
        for (const bad of [Task.builder().setTools(["unknown"]),
                           Task.builder().onBeforeRun({module:"app", handler:"unknown"})]) {
            try { other.tasks.create(bad.setMessage("bad").build()); throw Error("unexpected grant"); }
            catch(e) { if (!(e instanceof AccessDeniedError)) throw e; }
        }
        if (other.tasks.find().length) throw Error("registration leaked");
        const draft = Task.builder().setMessage("worker").setPriority(7).setMetadata({source:"worker"}).build();
        const created = other.tasks.create(draft);
        const child = created.subtasks.create(draft);
        if (child.parent.id !== created.id || created.contextId !== other.id ||
            created.priority !== 7 || created.metadata.source !== "worker" ||
            created.createdAt !== tasks.get(created.id).createdAt) throw Error("wrong registration");
        if (agent.run(created) !== created || created.status !== "submitted") throw Error("submit");
        try { await created.wait({timeout:1}); throw Error("wait returned early"); }
        catch(e) { if (e.code !== "TASK_WAIT_TIMEOUT") throw e; }
        const changes = tasks.get(created.id).events.subscribe();
        await created.pause();
        if (await created.wait() !== created || created.status !== "paused") throw Error("pause");
        await created.resume();
        if (created.status !== "submitted") throw Error("resume");
        if ((await changes.next()).value.data.status !== "paused" ||
            !(await changes.next()).done) throw Error("pause did not end subscription");
        try {
            await task.cancel();
            if (revoked) throw Error("cancel should be denied");
        } catch(e) {
            if (!revoked || !(e instanceof AccessDeniedError)) throw e;
        }
        if (!revoked && await task.wait() !== task) throw Error("wait identity");
        const expected = revoked ? "created" : "canceled";
        if (task.cancelStatus !== undefined || found[0].status !== expected || children[0].status !== expected) throw Error("stale handle");
    "#,
    );
    let ctx = &mut ex.env.ctx;
    register_agents(ctx, agents, delegated)?;
    ctx.register_global_property(
        js_string!("revoked"),
        revoke,
        boa_engine::property::Attribute::empty(),
    )
    .unwrap();
    ctx.register_global_property(
        js_string!("id"),
        js_string!(id.as_str()),
        boa_engine::property::Attribute::empty(),
    )
    .unwrap();
    let hidden = independent
        .run(Request::send(
            &tx,
            "a".into(),
            Command::Read(crate::agents::store::Scope::Tasks, Some(id)),
        ))
        .await
        .unwrap()?;
    assert!(matches!(hidden, crate::agents::requests::Reply::Records(v) if v.is_empty()));
    ctx.insert_data(tx);
    assert_eq!(run(ex).await?, ExitReason::Completed);
    done.send(()).unwrap();
    Ok(())
}

#[tokio::test]
async fn nested_task_request_from_filter() -> Result<()> {
    nested_request(false).await
}

#[tokio::test]
async fn queued_cancel_checks_revoked_permission() -> Result<()> {
    nested_request(true).await
}

async fn nested_request(revoke: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("app.js"),
        r#"
        const expected = revoked ? "created" : "canceled";
        const tasks = Agent.get("a").tasks;
        const task = tasks.create(Task.builder().setMessage("test").build());
        task.subtasks.create(Task.builder().setMessage("child").build());
        const found = tasks.find({filter: t => {
            if (t.id !== task.id) return false;
            inspect(t.id);
            return tasks.get(t.id).status === expected;
        }});
        if (found.length !== 1 || task.status !== expected) throw Error("stale local handle");
        const submitted = tasks.find({filter: t => t.status === "submitted"});
        if (submitted.length !== 1 || submitted[0].metadata.source !== "worker" ||
            submitted[0].subtasks.find().length !== 1) throw Error("missing worker registration");
    "#,
    )?;
    let config = toml::from_str::<ConfigFile>(PROJECT)?.resolve(dir.path())?;
    let (_stop, rx) = watch::channel(false);
    let prepared = crate::Runtime::new(config).prepare(rx.clone()).await?;
    let config = &prepared.runtime.config;
    let group = &config.groups["app"];
    let id = group.new_instance().id;
    let mut resources = prepared.resources;
    let registry = resources.agents.clone();
    resources.execution = ExecutionContext::root(config.access.instance("app", id));
    let mut ex = Executor::new(
        &config.module_dir,
        group,
        rx,
        bindings::ChannelAccess {
            id,
            channels: Default::default(),
        },
        resources,
    )
    .await?;
    let (dispatch, call) = oneshot::channel::<Call>();
    ex.env.ctx.insert_data(dispatch);
    ex.env
        .ctx
        .register_global_property(
            js_string!("revoked"),
            revoke,
            boa_engine::property::Attribute::empty(),
        )
        .unwrap();
    ex.env
        .ctx
        .register_global_builtin_callable(
            js_string!("inspect"),
            1,
            NativeFunction::from_fn_ptr(|_, args, ctx| {
                let id = args[0].as_string().unwrap().to_std_string().unwrap();
                let dispatch = *ctx.remove_data::<oneshot::Sender<Call>>().unwrap();
                let (done, reply) = oneshot::channel();
                let owner = ExecutionContext::current();
                assert!(dispatch.send((id, owner.clone(), done)).is_ok());
                fiber::wait(ctx, reply).unwrap().unwrap();
                assert!(owner.is_current());
                Ok(JsValue::undefined())
            }),
        )
        .unwrap();
    let (tx, mut requests) = mpsc::channel::<Request>(1);
    let access = config.access.instance("app", group.new_instance().id);
    let agents = registry.agents.clone();
    let worker = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(peer(call, tx, access, revoke, agents))
    });
    let (client, mut queue) = crate::agents::requests::Queue::new(&registry);
    // Intercept the request before the registry sees it to force the revocation race.
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        let work = run(ex);
        tokio::pin!(work);
        loop {
            tokio::select! {
                result = &mut work => break result,
                () = queue.step() => {}
                Some(request) = requests.recv() => {
                    assert!(registry.store.try_borrow_mut().is_ok());
                    if revoke && matches!(request.command, Command::Control(_, crate::agents::Control::Cancel)) {
                        assert!(config.access.revoke("group:app", "agent:a", "manage")?);
                    }
                    assert!(client.try_send(request).is_ok());
                }
            }
        }
    }).await;
    queue.shutdown().await;
    worker.join().unwrap()?;
    assert_eq!(result??, ExitReason::Completed);
    Ok(())
}

async fn invoke_inner(ctx: &RefCell<&mut Context>) -> JsResult<JsValue> {
    let parent = ExecutionContext::current();
    let mut nested = parent
        .child(None)
        .hook("beforeRun", "app", "inner")
        .unwrap();
    let mut second = script(
        r#"
    export async function inner() {
        const a = Agent.get("a"), access = Access.current();
        if (access.initiator.id === access.executor.id || a.stats.queued !== 0)
            throw Error("wrong delegated access");
        await Promise.resolve();
        try { a.stats; throw Error("exposed revoked result"); }
        catch(e) { if (!(e instanceof AccessDeniedError)) throw e; }
        checkPath();
        return true;
    }
"#,
    );
    {
        let ctx = ctx.borrow();
        nested.access = parent
            .access
            .delegate(&ctx.get_data::<ExecutionContext>().unwrap().access);
        let agents = ctx
            .get_data::<crate::agents::Registry>()
            .unwrap()
            .agents
            .clone();
        assert_eq!(parent.deadline(), nested.deadline());
        register_agents(&mut second.env.ctx, agents, nested).unwrap();
        second
            .env
            .ctx
            .insert_data(ctx.get_data::<mpsc::Sender<Request>>().unwrap().clone());
    }
    second.env.ctx.register_global_builtin_callable(
        js_string!("checkPath"),
        0,
        NativeFunction::from_fn_ptr(|_, _, ctx| {
            let current = ExecutionContext::current();
            assert!(execution(ctx).is_current());
            assert!(current.deadline().is_some());
            assert!(current.hook("beforeStart", "app", "outer").is_err());
            assert!(current.hook("beforeRun", "app", "inner").is_err());
            Ok(JsValue::undefined())
        }),
    )?;
    let result = second
        .call_json("inner", &serde_json::Value::Null, |_| Ok(None))
        .await
        .unwrap();
    assert_eq!(result, Some(true.into()));
    assert!(parent.is_current());
    assert!(parent.hook("beforeRun", "app", "inner").is_ok());
    Ok(JsValue::undefined())
}

#[tokio::test]
async fn nested_hooks_recheck_view_after_the_owner_replies() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("app.js"), "")?;
    let project = format!(
        r#"{PROJECT}
        [[instance]]
        id="peer"
        module="app"
        [[instance.access.agent]]
        id="a"
        actions=["view"]
    "#
    );
    let config = toml::from_str::<ConfigFile>(&project)?.resolve(dir.path())?;
    let registry = crate::agents::Registry::new(&config, &Default::default(), &Default::default())?;
    let agents = registry.agents.clone();
    let access = config.access.instance("app", crate::InstanceId::next());
    let peer = config.access.instance("peer", crate::InstanceId::next());
    let outer = ExecutionContext::root(access)
        .child(Some(tokio::time::Instant::now() + Duration::from_secs(5)))
        .hook("beforeStart", "app", "outer")?;
    let (forward, mut requests) = mpsc::channel::<(Request, oneshot::Sender<()>)>(1);
    let worker = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async move {
            let (tx, mut rx) = mpsc::channel(1);
            let mut first = script(r#"
                export async function outer() {
                    const caller = Access.current().executor.id;
                    await invokeInner();
                    if (Access.current().executor.id !== caller || Agent.get("a").stats.queued !== 0)
                        throw Error("outer hook lost its rights");
                    return true;
                }
            "#);
            register_agents(&mut first.env.ctx, agents, outer.clone())?;
            first.env.ctx.insert_data(tx);
            first.env.ctx.insert_data(ExecutionContext::root(peer));
            first.env.ctx.register_global_builtin_callable(
                js_string!("invokeInner"), 0,
                NativeFunction::from_async_fn(async |_, _, ctx| invoke_inner(ctx).await),
            ).unwrap();
            let work = fiber::run(outer, async move {
                first.call_json("outer", &serde_json::Value::Null, |_| Ok(None)).await
            });
            tokio::pin!(work);
            loop {
                tokio::select! {
                    result = &mut work => {
                        assert_eq!(result?, Some(true.into()));
                        return Ok::<_, anyhow::Error>(());
                    }
                    Some(request) = rx.recv() => {
                        // Do not poll JS between delivery of the reply and revocation.
                        let (done, wait) = oneshot::channel();
                        assert!(forward.send((request, done)).await.is_ok());
                        wait.await?;
                    }
                }
            }
        })
    });
    let mut reads = 0;
    while let Some((request, done)) = requests.recv().await {
        assert!(matches!(request.command, Command::Stats));
        request.handle(&registry).await;
        reads += 1;
        if reads == 2 {
            assert!(config.access.revoke("group:peer", "agent:a", "view")?);
        }
        done.send(()).unwrap();
    }
    worker.join().unwrap()?;
    assert_eq!(reads, 3);
    Ok(())
}

async fn run_worker(dir: &std::path::Path, project: &str, code: &str) -> Result<()> {
    std::fs::write(
        dir.join("app.js"),
        format!("{code}\nawait Channel.get('done').recv();"),
    )?;
    let project = format!(
        r#"
        [runtime]
        instance_threads=1
        {project}
        [[instance.access.channel]]
        id="done"
        actions=["recv"]
        [[channel]]
        id="done"
        publish=true
        capacity=0
    "#
    );
    let mut config = toml::from_str::<ConfigFile>(&project)?.resolve(dir)?;
    config.groups.get_mut("app").unwrap().restart.max_retries = 0;
    let runtime = crate::Runtime::new(config);
    let done = runtime.channel("done").unwrap();
    let (shutdown, mut stop) = watch::channel(false);
    tokio::time::timeout(Duration::from_secs(5), async {
        let run = runtime.run(stop.clone());
        tokio::pin!(run);
        tokio::select! {
            result = &mut run => {
                result?;
                anyhow::bail!("runtime exited before worker reached the barrier");
            }
            ready = done.wait_writable(&mut stop) => assert!(ready),
        }
        shutdown.send(true)?;
        run.await
    })
    .await?
}

#[tokio::test]
async fn delegated_input_survives_worker_and_registry_restart() -> Result<()> {
    use serde_json::{Value, json};
    use spore_http::{Router, Server, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let route = post(move |body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let choice = match count.fetch_add(1, Ordering::SeqCst) {
            0 => json!({"finish_reason":"tool_calls","message":{"role":"assistant","content":null,
                "tool_calls":[{"id":"q","type":"function","function":{"name":"request_input",
                    "arguments":json!({"question":"Where?"}).to_string()}}]}}),
            _ => json!({"finish_reason":"stop","message":{"role":"assistant",
                "content":request["messages"][3]["content"]}}),
        };
        json!({"choices":[choice]}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join("journal"))?;
    let project = format!(
        r#"
        [access]
        mode="strict"
        [[volume]]
        id="journal"
        path="journal"
        [[model]]
        id="chat"
        engine="openai-chat"
        model="Qwen"
        base_url="http://{}/v1/"
        [[role]]
        id="worker"
        [[role.model]]
        id="chat"
        actions=["run"]
        [[role.tool]]
        id="request_input"
        actions=["view","call"]
        [[agent]]
        id="a"
        model="chat"
        instruction="Owner"
        roles=["worker"]
        tools=["request_input"]
        [agent.recovery]
        volume="journal"
        [[agent.agents]]
        id="b"
        [[agent.access.agent]]
        id="b"
        actions=["delegate"]
        [[agent]]
        id="b"
        model="chat"
        instruction="Ask"
        roles=["worker"]
        tools=["request_input"]
        [[module]]
        name="app"
        entrypoint="app.js"
        [module.js]
        capabilities=["agent","channel"]
        [[instance]]
        id="app"
        module="app"
        roles=["worker"]
        [[instance.access.agent]]
        id="a"
        actions=["view","run","delegate","send"]
        [[instance.access.agent]]
        id="b"
        actions=["view","run"]
        [[instance.scheduler]]
        min=1
        max=1
    "#,
        server.local_addr()
    );
    run_worker(dir.path(), &project, r#"
        const a = Agent.get("a"), b = Agent.get("b");
        const draft = Task.builder().setDetached(true).setMessage("ask").build();
        const root = a.tasks.create(draft);
        const child = root.subtasks.create(draft);
        try { child.delegate(a); throw Error("self delegation"); }
        catch(e) { if (!(e instanceof AccessDeniedError)) throw e; }
        if (child.status !== "created" || child.executorId !== undefined) throw Error("partial delegation");
        if (child.delegate(b) !== child) throw Error("identity");
        await root.wait({timeout:3000});
        if (root.status !== "inputRequired" || child.executorId !== "b" || child.ownerId !== "a" ||
            child.status !== "inputRequired" || b.tasks.find().length) throw Error("delegation");
    "#).await?;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    run_worker(
        dir.path(),
        &project,
        r#"
        const [root] = Agent.get("a").tasks.find({filter:t=>!t.parentId});
        const [child] = root.subtasks.find();
        if (root.status !== "inputRequired" || child.executorId !== "b") throw Error("recovery");
        const questions = root.events.find({filter:e => e.type === "inputRequired" &&
            root.events.get(e.id).data.sourceTaskId === child.id});
        if (questions.length !== 1 || !(questions[0] instanceof Event) ||
            !Object.isFrozen(questions[0].data) || questions[0].data.question !== "Where?") throw Error("question");
        const callId = questions[0].data.callId;
        if (!callId) throw Error("missing callId");
        for (const [t, id] of [[child, callId], [root, "wrong"]]) {
            try { await t.send({message:"stale",callId:id}); throw Error("wrong call"); }
            catch(e) { if (e.code !== "TASK_INVALID_STATE") throw e; }
        }
        await root.send({message:"north", callId});
        await child.wait({timeout:3000});
        if (child.status !== "completed" || child.result.message.content !== "north" ||
            !Object.isFrozen(child.result.message) || child.error !== undefined ||
            child.usage.steps !== 2 || !child.finishedAt || !child.startedAt ||
            root.status !== "created") throw Error("wrong continuation");
        const messages = child.messages.find();
        if (messages.map(m=>m.content).join() !== "ask,north,north" ||
            child.messages.get(messages[1].id).content !== "north" ||
            root.messages.find().length !== 1) throw Error("reply scope");
        try { child.events.get(questions[0].id); throw Error("cross-task read"); }
        catch(e) { if (!(e instanceof ReferenceError)) throw e; }
    "#,
    )
    .await?;
    server.stop().await?;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test]
async fn yielding_between_ready_jobs_preserves_the_submission_turn() -> Result<()> {
    let dir = tempfile::tempdir()?;
    run_worker(
        dir.path(),
        PROJECT,
        r#"
        const a = Agent.get("a");
        const t = a.run(a.tasks.create(Task.builder().setMessage("queued").build()));
        for (let i=0; i<256; ++i) await Promise.resolve();
        if (t.status !== "submitted" || a.stats.queued !== 1) throw Error("started early");
        await t.pause();
        if (t.status !== "paused" || t.startedAt !== undefined) throw Error("missed pause");
        await t.cancel();
    "#,
    )
    .await
}

#[tokio::test]
async fn worker_subscriptions_replay_publish_and_close_independently() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let project = PROJECT.replace(r#""manage""#, r#""manage","emit""#);
    run_worker(
        dir.path(),
        &project,
        r#"
        const a = Agent.get("a");
        const draft = Task.builder().setMessage("stream").build();
        const t = a.tasks.create(draft);
        const saved = a.tasks.get(t.id);
        const [start, input] = t.events.find();
        const other = a.tasks.create(draft);
        try { other.events.subscribe({after:start.id}); throw Error("wrong journal"); }
        catch(e) { if (!(e instanceof ReferenceError)) throw e; }
        for (const kind of ["", "delta", "message", "status"]) {
            try { t.emit(kind, {}); throw Error("invalid kind"); }
            catch(e) { if (!(e instanceof TypeError)) throw e; }
        }
        const tail = saved.events.subscribe();
        const replay = saved.events.subscribe({after:start.id});
        const data = {n:1};
        t.emit("progress", data);
        data.n = 2;
        const {value:first} = await tail.next();
        if (first.type !== "progress" || first.data.n !== 1) throw Error("tail");
        const [x,y] = await Promise.all([replay.next(), replay.next()]);
        if (x.value.id !== input.id || y.value.id !== first.id) throw Error("after");
        const pending = tail.next();
        await tail.return();
        if (!(await pending).done || !(await tail.next()).done) throw Error("return");
        const live = replay.next();
        saved.emit("progress", data);
        if ((await live).value.data.n !== 2) throw Error("live");
        await t.cancel();
        if ((await replay.next()).value.data.status !== "canceled" ||
            !(await replay.next()).done || !(await saved.events.subscribe().next()).done)
            throw Error("terminal");
        const history = [];
        for await (const event of t.events) history.push(event.type);
        if (history.join() !== "status,message,progress,progress,status") throw Error("iterator");
        try { t.emit("progress", 3); throw Error("closed task"); }
        catch(e) { if (!(e instanceof TypeError)) throw e; }
    "#,
    )
    .await
}

#[tokio::test]
async fn worker_stream_preserves_delta_order_and_reports_overflow() -> Result<()> {
    use spore_http::{Router, Server, routing::post};
    let route = post(|body: String| async move {
        let request: serde_json::Value = serde_json::from_str(&body).unwrap();
        let count = if request["messages"][1]["content"] == "flood" {
            100
        } else {
            2
        };
        let chunk = r#"data: {"choices":[{"index":0,"delta":{"content":"x"},"finish_reason":null}]}

"#;
        chunk.repeat(count)
            + r#"data: {"choices":[{"index":0,"delta":{"content":"!"},"finish_reason":"stop"}]}

data: [DONE]

"#
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let dir = tempfile::tempdir()?;
    let project = PROJECT
        .replace(
            "https://example.invalid",
            &format!("http://{}", server.local_addr()),
        )
        .replace("[[model]]", "[[model]]\nstream=true")
        .replace(
            "[[instance.access.agent]]",
            "[[instance.access.model]]\nid='chat'\nactions=['run']\n[[instance.access.agent]]",
        );
    let result = run_worker(
        dir.path(),
        &project,
        r#"
        const a = Agent.get("a");
        const make = msg => a.tasks.create(Task.builder().setMessage(msg).build());
        const t = make("short"), stream = t.events.subscribe();
        a.run(t);
        const events = [];
        for await (const e of stream) events.push(e);
        const deltas = events.filter(e=>e.type === "delta");
        if (deltas.map(e=>e.data.text).join("") !== "xx!" ||
            events.at(-1).type !== "final" || t.events.find().some(e=>e.type === "delta"))
            throw Error("live fragments");
        try { t.events.subscribe({after:deltas[0].id}); throw Error("transient position"); }
        catch(e) { if (!(e instanceof ReferenceError)) throw e; }
        const flood = make("flood"), slow = flood.events.subscribe();
        await a.run(flood).wait();
        if (flood.result.message.content !== "x".repeat(100)+"!") throw Error("blocked generation");
        try { await slow.next(); throw Error("no overflow"); }
        catch(e) { if (!(e instanceof AgentError) || e.code !== "EVENT_STREAM_OVERFLOW") throw e; }
        if (!(await slow.next()).done) throw Error("overflow did not close");
    "#,
    )
    .await;
    server.stop().await?;
    result
}

#[tokio::test]
async fn worker_approvals_keep_sensitive_arguments_private_and_decide_once() -> Result<()> {
    use serde_json::{Value, json};
    use spore_http::{Router, Server, routing::post};
    let route = post(|body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        let choice = if request["messages"].as_array().unwrap().len() == 2 {
            json!({"finish_reason":"tool_calls","message":{"role":"assistant","content":null,
                "tool_calls":[{"id":"call","type":"function","function":{"name":"stock",
                    "arguments":json!({"sku":"private-arg"}).to_string()}}]}})
        } else {
            let text = if request["messages"][3]["content"] == "private-arg" {
                "allowed"
            } else {
                "denied"
            };
            json!({"finish_reason":"stop","message":{"role":"assistant","content":text}})
        };
        json!({"choices":[choice]}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("inventory.js"),
        "export function read({sku}) { return sku; }",
    )?;
    let project = PROJECT
        .replace(
            "https://example.invalid",
            &format!("http://{}", server.local_addr()),
        )
        .replace(
            "instruction=\"Test\"",
            r#"instruction="Test"
        tools=["stock"]
        [[agent.access.tool]]
        id="stock"
        actions=["view","call"]"#,
        )
        + r#"
        [[instance.access.model]]
        id="chat"
        actions=["run"]
        [[instance.access.tool]]
        id="stock"
        actions=["view","call"]
        [[module]]
        name="inventory"
        entrypoint="inventory.js"
        [[tool]]
        id="stock"
        module="inventory"
        handler="read"
        input_schema={type="object"}
        annotations={sensitive=true}
        approval="always"
    "#;
    let start = r#"
        const a = Agent.get("a");
        const start = () => a.run(a.tasks.create(Task.builder().setMessage("check").build()));
        const t = await start().wait();
        if (t.status !== "approvalRequired") throw Error("approval missing: "+t.status+" "+t.error?.code);
        const [item] = t.approvals.find({filter: x => t.approvals.get(x.id).status === "pending"});
        if (item.tool !== "stock" || item.taskId !== t.id || !Object.isFrozen(item) ||
            JSON.stringify(t.events.find()).includes("private-")) throw Error("public fields");
    "#;
    run_worker(dir.path(), &project, &format!("{start}{}",r#"
        if ("arguments" in item || "reason" in t.approvals.get(item.id)) throw Error("private fields");
        try { await item.approve(); throw Error("unexpected decision"); }
        catch(e) { if (!(e instanceof AccessDeniedError)) throw e; }
        if (item.status !== "pending") throw Error("changed after denial");
        await t.cancel();
        if (item.status !== "canceled") throw Error("stale handle");
    "#)).await?;
    let granted = project.replace(r#""manage""#, r#""manage","approve""#);
    run_worker(dir.path(), &granted, &format!("{start}{}",r#"
        if (item.arguments.sku !== "private-arg" || !Object.isFrozen(item.arguments)) throw Error("details");
        const second = await start().wait();
        try { second.approvals.get(item.id); throw Error("wrong task"); }
        catch(e) { if (!(e instanceof ReferenceError)) throw e; }
        await t.approvals.get(item.id).approve();
        try { await item.reject("too late"); throw Error("double decision"); }
        catch(e) { if (e.code !== "TASK_INVALID_STATE") throw e; }
        const [other] = second.approvals.find();
        await other.reject("private-reason");
        await Promise.all([t.wait(), second.wait()]);
        if (item.status !== "approved" || other.status !== "rejected" ||
            t.result.message.content !== "allowed" || second.result.message.content !== "denied" ||
            JSON.stringify(second.events.find()).includes("private-")) throw Error("decision");
    "#)).await?;
    server.stop().await
}

#[tokio::test]
async fn worker_artifact_versions_and_task_inputs_share_the_owner_catalog() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let project = PROJECT.replace(r#""manage""#, r#""manage","emit","delete""#);
    run_worker(dir.path(), &project, r#"
        const a = Agent.get("a");
        const c = a.contexts.create(Context.builder().build());
        const t = c.tasks.create(Task.builder().setMessage("publish").build());
        const draft = Artifact.builder().setName("report").setData({n:1}).setMetadata({x:{n:2}}).build();
        const first = await c.artifacts.create(draft);
        const live = await t.artifacts.create(draft);
        const updated = await live.update({n:2});
        const restored = await live.restore();
        const catalog = a.contexts.get(c.id).artifacts;
        const versions = live.versions.find({filter:v => catalog.get("report",{version:v.version}).id === v.id});
        if (versions.length !== 4 || live.previous().id !== first.id || live.next().id !== updated.id ||
            first.latest().id !== restored.id || restored.version !== 3 || restored.checksum !== live.checksum ||
            restored.taskId !== t.id || !Object.isFrozen(restored.metadata.x)) throw Error("version history");
        if ((await updated.json()).n !== 2 || (await restored.json()).n !== 1 ||
            (await first.read({offset:2,length:1}))[0] !== 110) throw Error("contents");
        try { t.artifacts.get("report",{version:0}); throw Error("task scope"); }
        catch(e) { if (!(e instanceof ReferenceError)) throw e; }
        const peer = a.tasks.get(t.id).artifacts.get("report");
        restored.pin();
        if (!peer.pinned) throw Error("missing pin");
        peer.unpin();
        if (restored.pinned || t.events.find({filter:e=>e.type==="artifact"}).at(-1).data.action !== "unpinned")
            throw Error("stale pin");
        try { await catalog.clear(); throw Error("deleted active"); }
        catch(e) { if (e.code !== "ARTIFACT_IN_USE") throw e; }
        if (catalog.find().length !== 4) throw Error("partial deletion");
        await t.cancel();
        const builder = Task.builder().setMessage("inspect").setArtifacts([first]);
        const request = builder.build();
        const task = a.tasks.create(request);
        try { await first.delete(); throw Error("deleted input"); }
        catch(e) { if (e.code !== "ARTIFACT_IN_USE") throw e; }
        await task.cancel();
        await first.delete();
        const count = a.tasks.find().length;
        for (const use of [()=>first.text(), ()=>builder.setArtifacts([first]), ()=>a.tasks.create(request)]) {
            try { await use(); throw Error("stale version"); }
            catch(e) { if (e.code !== "ARTIFACT_DELETED") throw e; }
        }
        if (a.tasks.find().length !== count) throw Error("partial registration");
        await catalog.delete("report");
        if (catalog.find().length || t.artifacts.find().length) throw Error("stale catalog");
    "#).await
}

#[tokio::test]
async fn worker_artifact_permissions_are_independent() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let setup = r#"
        const catalog = Agent.get("a").contexts.create(Context.builder().build()).artifacts;
        const publish = () => catalog.create(Artifact.builder().setName("doc").setData("ok").build());
        function denied(f) {
            try { f(); throw Error("missing permission check"); }
            catch(e) { if (!(e instanceof AccessDeniedError)) throw e; }
        }
    "#;
    run_worker(dir.path(), PROJECT, &format!("{setup}denied(publish);")).await?;
    run_worker(
        dir.path(),
        &PROJECT.replace("manage", "emit"),
        &format!(
            "{setup}{}",
            r#"
        const item = await publish();
        denied(()=>item.pin());
        denied(()=>item.delete());
        denied(()=>catalog.clear());
        if (await item.text() !== "ok") throw Error("denied mutation changed version");
    "#
        ),
    )
    .await
}

#[tokio::test]
async fn one_worker_shares_hook_tasks_with_two_isolated_instances() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("hooks.js"),
        r#"
        export function create(event) {
            Agent.get("a").tasks.create(Task.builder().setMessage(event.subject)
                .setMetadata({owner:event.subject}).build());
            return event.allow();
        }
        export function ready(event) {
            const tasks = Agent.get("a").tasks;
            const [task] = tasks.find({filter:t=>tasks.get(t.id).status === "created"});
            task.emit("ready", event.subject);
        }
    "#,
    )?;
    let check = r#"
        const tasks = Agent.get("a").tasks;
        const found = tasks.find({filter:t=>tasks.get(t.id).status === "created"});
        const task = found[0];
        const owner = Access.current().executor.id;
        if (found.length !== 1 || task.metadata.owner !== owner ||
            task.events.find().at(-1).data !== owner) throw Error("wrong hook task");
    "#;
    std::fs::write(
        dir.path().join("peer.js"),
        format!(
            "{check}{}",
            r#"
        await Channel.get("gate").send(Message.builder().build());
        await task.wait();
    "#
        ),
    )?;
    let hooks = r#"
        [instance.hooks]
        before_start=[{module="hooks",handler="create",capabilities=["agent"]}]
        after_ready=[{module="hooks",handler="ready",capabilities=["agent"]}]
    "#;
    let project = format!(
        r#"
        [[channel]]
        id="gate"
        publish=true
        capacity=0
        [[module]]
        name="hooks"
        entrypoint="hooks.js"
        [[module]]
        name="peer"
        entrypoint="peer.js"
        [[instance]]
        id="peer"
        module="peer"
        [[instance.access.agent]]
        id="a"
        actions=["view","run","emit"]
        [[instance.access.channel]]
        id="gate"
        actions=["send"]
        {hooks}
        {project}
        [[instance.access.channel]]
        id="gate"
        actions=["recv"]
        {hooks}
    "#,
        project = PROJECT.replace(r#""manage""#, r#""manage","emit""#)
    );
    run_worker(
        dir.path(),
        &project,
        &format!(
            "{check}{}",
            r#"
        await Channel.get("gate").recv();
        await task.cancel();
        if (task.status !== "canceled" || tasks.find().length !== 1) throw Error("stale handle");
    "#
        ),
    )
    .await
}

#[tokio::test]
async fn pool_only_starts_a_registry_queue_for_selected_agent_groups() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("app.js"), "")?;
    let project = format!(
        r#"
        [runtime]
        instance_threads=1
        {PROJECT}
        [[module]]
        name="plain"
        entrypoint="app.js"
        [module.js]
        capabilities=[]
        [[instance]]
        id="plain"
        module="plain"
    "#
    );
    let config = toml::from_str::<ConfigFile>(&project)?.resolve(dir.path())?;
    let (_stop, rx) = watch::channel(false);
    let prepared = crate::Runtime::new(config).prepare(rx).await?;
    let (_pool, queue) = crate::pool::Pool::start(&prepared.runtime, &prepared.resources)?;
    assert!(queue.is_some());
    Ok(())
}

#[tokio::test]
async fn worker_forks_share_owner_permissions_queues_and_lifetime() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let project = PROJECT.replace(r#""manage""#, r#""manage","fork","delegate","emit""#)
        + r#"
        [[instance.access.model]]
        id="chat"
        actions=["run"]
    "#;
    run_worker(dir.path(), &project, r#"
        async function fails(code, fn) {
            try { await fn(); throw Error("missing "+code); }
            catch(e) { if (e.code !== code) throw e; }
        }
        const root = Agent.get("a");
        const child = root.fork({instruction:"child"});
        const nested = child.fork(root);
        if (child.parent !== root || nested.parent !== child || nested.instruction !== root.instruction ||
            root.children.get(child.id).instruction !== "child" || child.children.get(nested.id).parent !== child ||
            root.children.find({filter:c => c.children.find().length === 1}).length !== 1)
            throw Error("tree");
        try { Agent.get(child.id); throw Error("private agent"); }
        catch(e) { if (!(e instanceof ReferenceError)) throw e; }
        Access.current().require("agent:"+child.id, "manage");
        if (Access.current().can("agent:"+child.id, "send")) throw Error("inherited rights");
        await fails("ACCESS_DENIED",()=>child.fork({tools:["unknown"]}));
        await fails("AGENT_BUSY",()=>child.dispose());
        await Promise.all([nested.dispose(), nested.dispose()]);
        const independent = Agent.builder().from(child).setId("copy").build();
        const own = Agent.builder().setModel("chat").setId("own").build();
        if (independent.parent || independent.instruction !== "child" || own.model !== "chat" ||
            root.find().length !== 1) throw Error("builder");
        await fails("AGENT_ID_IN_USE",()=>Agent.builder().from(root).setId("copy").build());
        const draft = Task.builder().setMessage("hello").build();
        const job = own.tasks.create(draft);
        await job.cancel();
        if (job.status !== "canceled") throw Error("creator authority");
        await own.dispose();
        await independent.dispose();
        await child.pause();
        const task = child.run(child.tasks.create(draft));
        const delegated = root.tasks.create(draft).delegate(child);
        if (delegated.executorId !== child.id || child.stats.queued !== 2 ||
            child.stats.available !== 0 || root.stats.queued !== 0) throw Error("queue");
        const tail = child.tasks.get(task.id).events.subscribe();
        task.emit("progress", 7);
        if ((await tail.next()).value.data !== 7) throw Error("child stream");
        await fails("AGENT_BUSY",()=>child.dispose());
        const drain = child.drain();
        const late = child.run(child.tasks.create(draft));
        if (late.error?.code !== "AGENT_DRAINING") throw Error("late admission");
        await task.cancel();
        await delegated.cancel();
        await drain;
        await child.resume();
        if (!child.stats.available || child.stats.queued) throw Error("resume");
        await child.dispose();
        if (root.children.find().length || task.status !== "canceled" ||
            task.events.find().at(-1).data.status !== "canceled") throw Error("history");
        await fails("AGENT_DISPOSED",()=>child.tasks.create(draft));
        await fails("AGENT_DISPOSED",()=>child.fork());
        await fails("AGENT_ID_IN_USE",()=>Agent.builder().from(root).setId("copy").build());
    "#).await
}

#[tokio::test]
async fn worker_a2a_delegation_sends_only_the_selected_version_to_its_recipient() -> Result<()> {
    let dir = tempfile::tempdir()?;
    use serde_json::{Value, json};
    use spore_http::{
        Router, Server,
        http::HeaderMap,
        routing::{get, post},
    };
    use std::sync::{Arc, Mutex};
    let sent = Arc::new(Mutex::new(Vec::new()));
    let log = sent.clone();
    let card = get(|headers: HeaderMap| async move {
        let host = headers["host"].to_str().unwrap();
        json!({"defaultInputModes":["text/plain","application/*"],
               "supportedInterfaces":[{"url":format!("http://{host}/rpc"),"protocolVersion":"1.0","protocolBinding":"JSONRPC"}]}).to_string()
    });
    let rpc = post(move |body: String| async move {
        let request: Value = serde_json::from_str(&body).unwrap();
        log.lock()
            .unwrap()
            .push(request["params"]["message"]["parts"].clone());
        json!({"jsonrpc":"2.0","id":request["id"],"result":{"task":{
            "id":"remote-job","contextId":"remote-dialog","status":{"state":"TASK_STATE_COMPLETED"},
            "artifacts":[{"artifactId":"out","parts":[{"data":{"ok":true},"filename":"out.json","mediaType":"application/json"}]}]
        }}}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/card", card).route("/rpc", rpc),
        Default::default(),
    )
    .await?;
    let mut project = PROJECT
        .replace(r#""manage""#, r#""manage","emit","delegate","fork""#)
        .replace(
            "[[module]]",
            r#"
        [[agent.agents]]
        id="remote"
        [[agent.access.agent]]
        id="remote"
        actions=["delegate"]
        [[module]]"#,
        );
    for id in ["remote", "other"] {
        project += &format!(
            r#"
            [[instance.access.agent]]
            id="{id}"
            actions=["view","run","fork"]
            [[agent]]
            id="{id}"
            [agent.a2a]
            card_url="http://{}/card"
        "#,
            server.local_addr()
        );
    }
    let result = run_worker(dir.path(), &project, r#"
        const root = Agent.get("a"), remote = Agent.get("remote"), other = Agent.get("other");
        function blocked(code, f) {
            try { f(); throw Error("missing "+code); }
            catch(e) { if (e.code !== code) throw e; }
        }
        if ("model" in remote || "instruction" in remote) throw Error("remote description");
        blocked("A2A_FORK_UNSUPPORTED",()=>remote.fork());
        blocked("A2A_FORK_UNSUPPORTED",()=>root.fork(remote));
        const ctx = root.contexts.create(Context.builder().build());
        const first = await ctx.artifacts.create(Artifact.builder().setName("report.json")
            .setData({n:1}).setMetadata({private:true}).build());
        const draft = Task.builder().setMessage("check").setArtifacts([first],remote).build();
        await first.update({n:2});
        blocked("ARTIFACT_REMOTE_UNSUPPORTED",()=>other.tasks.create(draft));
        const wrong = root.tasks.create(Task.builder().setMessage("wrong").setArtifacts([first],other).build());
        blocked("ARTIFACT_REMOTE_UNSUPPORTED",()=>wrong.delegate(remote));
        if (wrong.status !== "created" || wrong.executorId !== undefined) throw Error("partial delegation");
        await wrong.cancel();
        const job = root.tasks.create(draft).delegate(remote);
        await job.wait({timeout:3000});
        if (job.status !== "completed" || job.executorId !== remote.id || job.remoteId !== "remote-job" ||
            job.remoteContextId !== "remote-dialog" || !(await job.artifacts.get("out.json").json()).ok)
            throw Error("remote result "+job.status+" "+job.error?.code);
    "#).await;
    server.stop().await?;
    result?;
    assert_eq!(
        *sent.lock().unwrap(),
        vec![
            json!([{"text":"check"},{"data":{"n":1},"filename":"report.json","mediaType":"application/json"}])
        ]
    );
    Ok(())
}

#[tokio::test]
async fn worker_restart_releases_temporary_capacity_and_rejects_stale_handles() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("app.js"),
        r#"
        const root = Agent.get("a");
        if (root.children.find().length) throw Error("old child still visible");
        const child = root.fork();
        try { root.fork(); throw Error("capacity"); }
        catch(e) { if (e.code !== "TEMPORARY_AGENT_LIMIT") throw e; }
        await child.pause();
        const t = child.run(child.tasks.create(Task.builder().setMessage("held").build()));
        if (child.stats.queued !== 1) throw Error("queue");
        await Channel.get("out").send(Message.builder().setField(child.id,Bytes.copyFrom(new Uint8Array([1]))).build());
    "#,
    )?;
    let project = format!(
        r#"
        [runtime]
        instance_threads=1
        max_temporary_agents=1
        {}
        [[instance.scheduler]]
        min=1
        max=1
        restart={{policy="always", delay_ms=0, max_retries=1}}
        [[instance.access.channel]]
        id="out"
        actions=["send"]
        [[channel]]
        id="out"
        capacity=2
        publish=true
    "#,
        PROJECT.replace(r#""manage""#, r#""manage","fork""#)
    );
    let config = toml::from_str::<ConfigFile>(&project)?.resolve(dir.path())?;
    let runtime = crate::Runtime::new(config);
    let out = runtime.channel("out").unwrap();
    let (shutdown, mut stop) = watch::channel(false);
    let prepared = runtime.prepare(stop.clone()).await?;
    let registry = prepared.resources.agents.clone();
    let signal = stop.clone();
    let observe = async {
        for id in ["temporary-1", "temporary-2"] {
            assert!(out.wait_readable(&mut stop).await);
            assert!(
                out.try_recv()?
                    .unwrap()
                    .contains_key(&id.encode_utf16().collect::<Vec<_>>())
            );
        }
        assert!(registry.live("temporary-1").is_err());
        shutdown.send(true)?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::try_join!(prepared.run(signal), observe)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn worker_builder_recovers_owner_exit_without_configured_agents() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join("journal"))?;
    let project = r#"
        [runtime]
        instance_threads=1
        [access]
        mode="strict"
        [[model]]
        id="chat"
        engine="openai-chat"
        model="Qwen"
        base_url="https://example.invalid/v1/"
        [[volume]]
        id="journal"
        path="journal"
        [[module]]
        name="app"
        entrypoint="app.js"
        [[instance]]
        id="app"
        module="app"
        [[instance.access.model]]
        id="chat"
        actions=["run"]
        [[instance.access.volume]]
        id="journal"
        actions=["list","read","write"]
        [[instance.scheduler]]
        min=1
        max=1
        restart={policy="never"}
    "#;
    for code in [
        r#"
        await helper.pause();
        const t = helper.run(helper.tasks.create(Task.builder().setDetached(true).setMessage("pending").build()));
        if (t.status !== "submitted") throw Error("expected pending");
        "#,
        r#"
        const [t] = helper.tasks.find();
        if (!t.detached || t.status !== "canceled" || t.startedAt !== undefined) throw Error("owner exit");
        "#,
    ] {
        std::fs::write(
            dir.path().join("app.js"),
            format!(
                r#"
            const helper = Agent.builder().setId("helper").setModel("chat").setRecoveryVolume("journal").build();
            {code}
        "#
            ),
        )?;
        let config = toml::from_str::<ConfigFile>(project)?.resolve(dir.path())?;
        let runtime = crate::Runtime::new(config);
        let (_shutdown, stop) = watch::channel(false);
        tokio::time::timeout(Duration::from_secs(5), runtime.run(stop)).await??;
    }
    Ok(())
}

#[tokio::test]
async fn filtered_snapshots_yield_between_batches_and_preserve_exceptions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = toml::from_str::<ConfigFile>(PROJECT)?.resolve(dir.path())?;
    let owner = ExecutionContext::root(config.access.instance("app", crate::InstanceId::next()));
    let (_shutdown, rx) = watch::channel(false);
    let prepared = crate::Runtime::new(config).prepare(rx).await?;
    let agents = prepared.resources.agents.agents.clone();
    for cancel in [false, true] {
        let mut ex = script(
            r#"
            const a = Agent.get("a");
            for (let i=0; i<130; i++) a.contexts.create(Context.builder().build());
            const seen = new Set();
            const selected = a.contexts.find({filter: c => {
                mark();
                seen.add(c.id);
                return seen.size % 2 === 0;
            }});
            if (seen.size !== 130 || selected.length !== 65) throw Error("wrong snapshot");
            const sentinel = Error("filter");
            let calls = 0;
            try {
                a.contexts.find({filter: () => { if (++calls === 65) throw sentinel; return false; }});
                throw Error("missed exception");
            } catch (e) { if (e !== sentinel) throw e; }
        "#,
        );
        let scope = owner.child(None);
        register_agents(&mut ex.env.ctx, agents.clone(), scope.clone())?;
        let marks = track_calls(&mut ex);
        let mut work = Box::pin(run(ex));
        poll_until(work.as_mut(), || marks.get() > 0).await;
        assert_eq!(marks.get(), 64);
        boa_gc::force_collect();
        assert_eq!(
            script("await Promise.resolve()").run().await?,
            ExitReason::Completed
        );
        if cancel {
            scope.cancel();
        }
        let result = tokio::time::timeout(Duration::from_secs(3), work).await??;
        assert_eq!(
            result,
            if cancel {
                ExitReason::Stopped
            } else {
                ExitReason::Completed
            }
        );
        assert_eq!(marks.get(), if cancel { 64 } else { 130 });
    }
    Ok(())
}
