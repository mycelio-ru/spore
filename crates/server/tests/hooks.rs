use anyhow::Result;
use server::{Builder, config::ConfigFile};
use std::time::Duration;
use tokio::sync::watch;

fn project(hooks: &str, worker: &str) -> Result<(tempfile::TempDir, server::config::Project)> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("worker.js"), worker)?;
    std::fs::write(
        dir.path().join("observer.js"),
        r#"
        let called = false;
        export async function record(event) {
            if (called || event.name !== "afterReady" || event.phase !== "after" ||
                event.instance.groupId !== "workers" || event.subject !== Access.current().executor.id ||
                event.subject !== "instance:" + event.instance.id || typeof Volume !== "undefined")
                throw Error("wrong snapshot");
            called = true;
            const key = event.instance.id;
            event.instance.id = "changed";
            await Channel.get("out").send(Message.builder().setField(key, Bytes.copyFrom(new Uint8Array([1]))).build());
        }
        export async function check(event) {
            if (event.phase !== "before" || event.name !== "beforeStart" || event.respond ||
                !Object.isFrozen(event) || !Object.isFrozen(event.instance) ||
                !Object.isFrozen(event.metadata)) throw Error("mutable snapshot");
            await Channel.get("out").send(Message.builder().build());
            return event.allow();
        }
        export function implicit() {}
        export function reject(event) { return event.deny("blocked"); }
        export function fake() { return {allow: true}; }
        export function fail() { throw Error("observer failed"); }
        export async function wait() { await Channel.get("hold").recv(); }
        export const invalid = 1;
    "#,
    )?;
    let source = format!(
        r#"
        [system.metrics]
        enabled = true
        [[channel]]
        id = "out"
        capacity = 128
        publish = true
        [[channel]]
        id = "hold"
        capacity = 0
        publish = true
        [[module]]
        name = "observer"
        entrypoint = "observer.js"
        [[module.metrics]]
        collect = ["contexts"]
        [module.js]
        capabilities = ["channel"]
        [[module]]
        name = "worker"
        entrypoint = "worker.js"
        [[instance]]
        id = "workers"
        module = "worker"
        [[instance.metrics]]
        collect = ["hooks"]
        [instance.hooks]
        {hooks}
    "#
    );
    let config = toml::from_str::<ConfigFile>(&source)?.resolve(dir.path())?;
    Ok((dir, config))
}

const RECORD: &str = "{module='observer',handler='record',capabilities=['channel']}";

#[tokio::test]
async fn isolated_chain_survives_error_and_timeout_on_each_restart() -> Result<()> {
    let (_dir, config) = project(
        &format!(
            r#"
        after_ready = [
            {RECORD},
            {{module='observer',handler='fail'}},
            {{module='observer',handler='wait',capabilities=['channel'],limits={{execution_timeout='100ms'}}}},
            {RECORD},
        ]
        [[instance.scheduler]]
        min = 1
        max = 1
        restart = {{policy='always', delay='0ms', max_retries=1}}
    "#
        ),
        r#"
        await Channel.get("out").send(Message.builder().setField("worker", Bytes.copyFrom(new Uint8Array([1]))).build());
    "#,
    )?;
    let builder = Builder::new(config);
    let out = builder.runtime.channel("out").unwrap();
    let (_tx, stop) = watch::channel(false);
    let start = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(3), builder.run(stop)).await??;
    assert!(start.elapsed() >= Duration::from_millis(200));
    let mut keys = Vec::new();
    while let Some(msg) = out.try_recv()? {
        keys.push(String::from_utf16(msg.keys().next().unwrap())?);
    }
    assert_eq!(keys.len(), 6, "{keys:?}");
    assert_eq!(keys[0], keys[1]);
    assert_eq!(keys[3], keys[4]);
    assert_ne!(keys[0], keys[3]);
    assert_eq!((&*keys[2], &*keys[5]), ("worker", "worker"));

    Ok(())
}

#[tokio::test]
async fn background_queue_is_bounded_and_drains_on_completion() -> Result<()> {
    let binding = "{module='observer',handler='record',capabilities=['channel'],background=true}";
    let (_dir, config) = project(
        &format!("after_ready=[{}]", vec![binding; 65].join(",")),
        "",
    )?;
    let metrics = config.settings.metrics.clone();
    let builder = Builder::new(config);
    let out = builder.runtime.channel("out").unwrap();
    let (_tx, stop) = watch::channel(false);
    builder.run(stop).await?;
    let mut count = 0;
    while out.try_recv()?.is_some() {
        count += 1;
    }
    assert_eq!(count, 64);
    let families = metrics.get("system").unwrap().gather();
    let metric = |name| {
        &families
            .iter()
            .find(|f| f.name() == name)
            .unwrap()
            .get_metric()[0]
    };
    assert_eq!(
        metric("spore_instance_hook_dropped_total")
            .get_counter()
            .value(),
        1.
    );
    assert_eq!(
        metric("spore_instance_hook_duration_seconds")
            .get_histogram()
            .sample_count(),
        64
    );
    let setup = metric("spore_js_context_creation_duration_seconds").get_histogram();
    assert_eq!(setup.sample_count(), 65); // Includes export validation.
    eprintln!(
        "mean context creation: {:.3} ms",
        1000. * setup.sample_sum() / setup.sample_count() as f64
    );
    Ok(())
}

#[tokio::test]
async fn stop_interrupts_waiting_observer() -> Result<()> {
    let (_dir, config) = project(
        &format!(
            "after_ready=[{RECORD},{{module='observer',handler='wait',capabilities=['channel']}}]"
        ),
        "throw Error('must not start')",
    )?;
    stop_waiting_hook(config).await
}

async fn stop_waiting_hook(config: server::config::Project) -> Result<()> {
    let builder = Builder::new(config);
    let out = builder.runtime.channel("out").unwrap();
    let (tx, stop) = watch::channel(false);
    tokio::time::timeout(Duration::from_secs(2), async {
        let (result, ()) = tokio::join!(builder.run(stop), async {
            while out.try_recv().unwrap().is_none() {
                tokio::task::yield_now().await;
            }
            tx.send_replace(true);
        });
        result
    })
    .await??;
    assert!(out.try_recv()?.is_none());
    Ok(())
}

#[tokio::test]
async fn rejects_unknown_points_privilege_escalation_and_non_functions() -> Result<()> {
    for bad in [
        "before_run=[]",
        "before_start=[{module='observer',handler='check',background=true}]",
        "after_ready=[{module='missing',handler='f'}]",
        "after_ready=[{module='observer',handler='f',capabilities=['volume']}]",
    ] {
        assert!(project(bad, "").is_err(), "{bad}");
    }
    let (_dir, config) = project("after_ready=[{module='observer',handler='invalid'}]", "")?;
    let (_tx, stop) = watch::channel(false);
    let error = Builder::new(config).prepare(stop).await.err().unwrap();
    assert!(format!("{error:#}").contains("not callable"), "{error:#}");
    Ok(())
}

const CHECK: &str = "{module='observer',handler='check',capabilities=['channel']}";

#[tokio::test]
async fn before_start_allows_explicit_and_implicit_decisions_in_order() -> Result<()> {
    let (_dir, config) = project(
        &format!(
            r#"
        before_start=[{CHECK},{{module='observer',handler='implicit'}},{CHECK}]
        after_ready=[{RECORD}]
    "#
        ),
        r#"
        const out = Channel.get("out");
        if (!out.tryRecv() || !out.tryRecv() || !out.tryRecv() || out.tryRecv()) throw Error("sequence");
    "#,
    )?;
    let (_tx, stop) = watch::channel(false);
    Builder::new(config).run(stop).await.map_err(Into::into)
}

#[tokio::test]
async fn before_start_fails_closed_and_skips_remaining_hooks_and_entrypoint() -> Result<()> {
    for (handler, expected) in [
        ("reject", "HOOK_DENIED"),
        ("fail", "observer failed"),
        ("fake", "invalid hook decision"),
        ("wait", "JS_EXECUTION_TIMEOUT"),
    ] {
        let (_dir, config) = project(
            &format!(
                r#"
            before_start=[
                {CHECK},
                {{module='observer', handler='{handler}', capabilities=['channel'], limits={{execution_timeout='150ms'}}}},
                {CHECK}
            ]
            after_ready=[{RECORD}]
            [[instance.scheduler]]
            min=1
            max=1
            restart={{policy='on_failure', delay='0ms', max_retries=1}}
        "#
            ),
            "await Channel.get('out').send(Message.builder().build());",
        )?;
        let builder = Builder::new(config);
        let out = builder.runtime.channel("out").unwrap();
        let (_tx, stop) = watch::channel(false);
        let error = builder.run(stop).await.unwrap_err();
        let text = format!("{error:#}");
        assert!(
            text.contains(expected) && text.contains("beforeStart"),
            "{text}"
        );
        for _ in 0..2 {
            assert!(out.try_recv()?.unwrap().is_empty());
        }
        assert!(out.try_recv()?.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn stop_during_before_start_neither_fails_nor_starts_instance() -> Result<()> {
    let (_dir, config) = project(
        &format!(
            r#"
        before_start=[{CHECK},{{module='observer',handler='wait',capabilities=['channel']}}]
        after_ready=[{RECORD}]
    "#
        ),
        "throw Error('must not start')",
    )?;
    stop_waiting_hook(config).await
}

#[tokio::test]
async fn module_load_failure_repeats_before_start_and_skips_after_ready() -> Result<()> {
    let (_dir, config) = project(
        &format!(
            "before_start=[{CHECK}]\nafter_ready=[{RECORD}]\n[[instance.scheduler]]\nmin=1\nmax=1\nrestart={{policy='on_failure',delay='0ms',max_retries=1}}"
        ),
        "const broken = ;",
    )?;
    let builder = Builder::new(config);
    let out = builder.runtime.channel("out").unwrap();
    let (_shutdown, stop) = watch::channel(false);
    let err = tokio::time::timeout(Duration::from_secs(3), builder.run(stop))
        .await?
        .unwrap_err();
    assert!(format!("{err:#}").contains("worker.js"), "{err:#}");
    for _ in 0..2 {
        assert!(out.try_recv()?.unwrap().is_empty());
    }
    assert!(out.try_recv()?.is_none());
    Ok(())
}

#[tokio::test]
async fn waiting_hook_keeps_tasks_private_and_rechecks_view_before_entry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("hooks.js"),
        r#"
        export function create(event) {
            Agent.get("helper").tasks.create(Task.builder().setMessage(event.subject).build());
            return event.allow();
        }
        export async function check(event) {
            const tasks = Agent.get("helper").tasks;
            const found = tasks.find({filter: t => tasks.get(t.id).status === "created"});
            if (found.length !== 1) throw Error("wrong task scope");
            const task = found[0];
            const group = event.instance.groupId;
            await Channel.get("gate-" + group).recv();
            if (group === "a") {
                for (const read of [() => task.status, () => tasks.get(task.id)]) {
                    try { read(); throw Error("stale access"); }
                    catch (e) { if (!(e instanceof AccessDeniedError)) throw e; }
                }
            } else {
                await task.cancel();
                if (tasks.get(task.id).status !== "canceled") throw Error("not canceled");
            }
            if (Access.current().executor.id !== event.subject) throw Error("wrong owner");
            await Channel.get("out").send(Message.builder()
                .setField(group + ":checked", Bytes.copyFrom(new Uint8Array([1]))).build());
        }
    "#,
    )?;
    std::fs::write(
        dir.path().join("worker.js"),
        r#"
        const group = Instance.getVar("group");
        if (typeof Agent !== "undefined" || Access.current().can("agent:helper", "view") !== (group === "b"))
            throw Error("wrong worker access");
        await Channel.get("out").send(Message.builder()
            .setField(group + ":started", Bytes.copyFrom(new Uint8Array([1]))).build());
    "#,
    )?;
    let mut source = String::from(
        r#"
        [runtime]
        instance_threads=1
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
        instruction="Test"
        [[agent.access.model]]
        id="chat"
        actions=["run"]
        [[channel]]
        id="out"
        capacity=4
        publish=true
        [[module]]
        name="hooks"
        entrypoint="hooks.js"
        [[module]]
        name="worker"
        entrypoint="worker.js"
        [module.js]
        capabilities=["channel","instance"]
    "#,
    );
    for (group, actions) in [("a", "'view','run'"), ("b", "'view','run','manage'")] {
        source += &format!(
            r#"
            [[channel]]
            id="gate-{group}"
            capacity=0
            publish=true
            [[instance]]
            id="{group}"
            module="worker"
            [[instance.vars]]
            group="{group}"
            [[instance.access.agent]]
            id="helper"
            actions=[{actions}]
            [[instance.access.channel]]
            id="gate-{group}"
            actions=["recv"]
            [[instance.access.channel]]
            id="out"
            actions=["send"]
            [instance.hooks]
            before_start=[{{module="hooks",handler="create",capabilities=["agent"]}}]
            after_ready=[{{module="hooks",handler="check",capabilities=["agent","channel"]}}]
        "#
        );
    }
    let builder = Builder::new(toml::from_str::<ConfigFile>(&source)?.resolve(dir.path())?);
    let gate_a = builder.runtime.channel("gate-a").unwrap();
    let gate_b = builder.runtime.channel("gate-b").unwrap();
    let out = builder.runtime.channel("out").unwrap();
    let (shutdown, mut stop) = watch::channel(false);
    let prepared = builder.prepare(stop.clone()).await?;
    let access = prepared.access_manager();
    let run = prepared.run(stop.clone());
    let observe = async {
        assert!(gate_a.wait_writable(&mut stop).await);
        assert!(gate_b.wait_writable(&mut stop).await);
        assert!(gate_b.try_send(runtime::Message::default()).is_ok());
        for expected in ["b:checked", "b:started", "a:checked", "a:started"] {
            if expected == "a:checked" {
                assert!(access.revoke("group:a", "agent:helper", "view")?);
                assert!(gate_a.try_send(runtime::Message::default()).is_ok());
            }
            assert!(out.wait_readable(&mut stop).await);
            let message = out.try_recv()?.unwrap();
            assert!(
                message.contains_key(&expected.encode_utf16().collect::<Vec<_>>()),
                "{expected}"
            );
        }
        shutdown.send(true)?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::time::timeout(Duration::from_secs(8), async {
        tokio::try_join!(async { run.await.map_err(anyhow::Error::from) }, observe)
    })
    .await??;
    Ok(())
}
