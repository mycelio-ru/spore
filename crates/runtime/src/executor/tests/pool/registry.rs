use super::*;
use crate::agents::requests::{Command, Request};
use tokio::sync::mpsc;

fn project(dir: &std::path::Path) -> Result<(crate::Settings, bindings::Resources)> {
    let mut config = crate::Settings::fixture(dir, 1)?;
    config.module("app", "app.js", Default::default());
    config.group("app", "app", Default::default())?;
    config.access = crate::fixtures::strict(
        &[
            ("app", "agent=[{id='a',actions=['view','run','manage']}]"),
            ("peer", "agent=[{id='a',actions=['view']}]"),
        ],
        &[("a", "model=[{id='chat',actions=['run']}]")],
    )?;
    let resources = crate::fixtures::agent("a", &config.access)?;
    Ok((config, resources))
}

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
            id: crate::instance::InstanceId::next(),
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
    let (config, mut resources) = project(dir.path())?;
    let (_stop, rx) = watch::channel(false);
    let group = &config.groups["app"];
    let id = group.new_instance().id;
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
    let (config, resources) = project(dir.path())?;
    let registry = resources.agents;
    let agents = registry.agents.clone();
    let access = config
        .access
        .instance("app", crate::instance::InstanceId::next());
    let peer = config
        .access
        .instance("peer", crate::instance::InstanceId::next());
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

#[tokio::test]
async fn pool_only_starts_a_registry_queue_for_selected_agent_groups() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("app.js"), "")?;
    let (mut config, resources) = project(dir.path())?;
    config.module("plain", "app.js", toml::from_str("capabilities=[]")?);
    config.group("plain", "plain", Default::default())?;
    let runtime = crate::Runtime::new(config);
    let (_pool, queue) = crate::pool::Pool::start(&runtime, &resources)?;
    assert!(queue.is_some());
    Ok(())
}

#[tokio::test]
async fn filtered_snapshots_yield_between_batches_and_preserve_exceptions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (config, resources) = project(dir.path())?;
    let owner = ExecutionContext::root(
        config
            .access
            .instance("app", crate::instance::InstanceId::next()),
    );
    let agents = resources.agents.agents.clone();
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
