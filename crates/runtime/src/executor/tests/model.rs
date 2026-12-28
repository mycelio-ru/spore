use super::{Executor, script};
use crate::{bindings, config::ConfigFile, models::load_models};
use anyhow::Result;
use std::{path::Path, sync::Arc, time::Duration};
use tokio::sync::{Mutex, watch};

// Use the real bindings and instance job executor with small, local ONNX models.
fn instance(code: &str) -> Result<(Executor, Arc<Mutex<inference::Model>>, watch::Sender<bool>)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/inference");
    let config = toml::from_str::<ConfigFile>(
        r#"
        [[model]]
        id = "dynamic"
        engine = "onnxruntime"
        path = "model/dynamic.onnx"
        [[model]]
        id = "pairs"
        engine = "onnxruntime"
        path = "model/pairs.onnx"
        [[module]]
        name = "worker"
        entrypoint = "check.js"
        [[instance]]
        id = "worker"
        module = "worker"
    "#,
    )?
    .resolve(&dir)?;
    let registry = load_models(&config.models, &Default::default())?;
    let crate::models::LoadedModel::Onnx(session) = registry["dynamic"].as_ref() else {
        unreachable!()
    };
    let session = session.clone();
    let mut executor = script(code);
    let (stop, signal) = watch::channel(false);
    let group = &config.groups["worker"];
    executor.env.ctx.insert_data(signal);
    bindings::register(
        &mut executor.env.ctx,
        &group.vars,
        bindings::ChannelAccess {
            id: group.new_instance().id,
            channels: Default::default(),
        },
        bindings::Resources {
            shared: bindings::Shared {
                models: registry,
                metrics: config.metrics.clone(),
                ..Default::default()
            },
            ..Default::default()
        },
        &Default::default(),
    )
    .map_err(|e| e.into_erased(&mut executor.env.ctx))?;
    Ok((executor, session, stop))
}

#[tokio::test]
async fn model_errors_and_named_outputs() -> Result<()> {
    let (task, _, _stop) = instance(
        r#"
        function throws(Type, fn) {
            try { fn(); } catch (e) { if (e instanceof Type) return; throw e; }
            throw Error("expected synchronous " + Type.name);
        }
        async function rejects(promise, Type, text) {
            if (!(promise instanceof Promise)) throw Error("expected Promise");
            try { await promise; } catch (e) {
                if (Type === ModelError && (!(e instanceof SporeError) || e.source !== "model" ||
                    e.code !== "MODEL_RUN_FAILED" || e.retryable !== false || !e.details.modelId))
                    throw Error("missing model error fields");
                if (e instanceof Type && e.message.includes(text)) return;
                throw e;
            }
            throw Error("expected rejection");
        }
        throws(TypeError, () => new Model());
        throws(TypeError, () => Model.get(0));
        throws(ReferenceError, () => Model.get("unknown"));
        throws(ReferenceError, () => Model.get("\uD800"));
        const m = Model.get("dynamic");
        if (!(m instanceof Model)) throw Error("expected Model");
        await rejects(m.run({}), TypeError, "Tensor");
        await rejects(m.chat([]), TypeError, "openai-chat");
        await rejects(Model.prototype.run.call({}), TypeError, "Model");
        await rejects(m.run(Tensor.fromShape([3], {dtype:"uint8"})), ModelError, "rank");
        const p = Model.get("pairs");
        await rejects(p.run(Tensor.fromShape([3])), ModelError, "Reshape");
        const {pairs} = await p.run(Tensor.fromShape([4]));
        if (pairs.shape.join() !== "2,2") throw Error("session unusable after failure");
        const result = await m.run(Tensor.fromTypedArray(new Uint8Array([5,6,7]), [1,3]));
        if (Object.getPrototypeOf(result) !== null || Object.keys(result).sort().join() !== "bytes,floats")
            throw Error("invalid named outputs");
        for (const [name, dtype] of [["bytes","uint8"], ["floats","float32"]]) {
            const t = result[name];
            if (!(t instanceof Tensor) || t.dtype !== dtype || t.shape.join() !== "1,3" ||
                t.toTypedArray().join() !== "5,6,7") throw Error("invalid " + name);
        }
    "#,
    )?;
    task.run().await.map(|_| ())
}

#[tokio::test]
async fn concurrent_calls_wait_without_blocking_a_peer() -> Result<()> {
    let (task, session, _stop) = instance(
        r#"
        const m = Model.get("dynamic");
        const results = await Promise.all([1, 2].map(n =>
            m.run(Tensor.fromTypedArray(new Uint8Array([n,n,n]), [1,3]))));
        if (results[0].bytes.toTypedArray().join() !== "1,1,1" ||
            results[1].bytes.toTypedArray().join() !== "2,2,2") throw Error("mixed results");
    "#,
    )?;
    let guard = session.lock().await;
    let references = Arc::strong_count(&session);
    let calls = task.run();
    tokio::pin!(calls);
    super::poll_until(calls.as_mut(), || {
        Arc::strong_count(&session) >= references + 2
    })
    .await;
    script("await Promise.resolve(1)").run().await?;
    drop(guard);
    tokio::time::timeout(Duration::from_secs(5), calls)
        .await?
        .map(|_| ())
}

#[test]
fn stopping_instance_releases_waiters_and_dispatched_work() -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()?
        .block_on(async {
            let (task, session, stop) = instance(
                r#"
            const m = Model.get("dynamic");
            const t = Tensor.fromShape([1,3], {dtype:"uint8"});
            await Promise.all([m.run(t), m.run(t)]);
            throw Error("resumed stopped instance");
        "#,
            )?;
            // Keep the worker pool busy: one call owns the session in a queued job,
            // the other awaits the session on the executor thread.
            let (release, wait) = std::sync::mpsc::channel();
            let blocker =
                tokio::task::spawn_blocking(move || wait.recv_timeout(Duration::from_secs(5)));
            let running = task.run();
            tokio::pin!(running);
            super::poll_until(running.as_mut(), || session.try_lock().is_err()).await;
            assert!(session.try_lock().is_err());
            let weak = Arc::downgrade(&session);
            drop(session);
            stop.send(true)?;
            tokio::time::timeout(Duration::from_secs(2), running).await??;
            release.send(())?;
            blocker.await??;
            // A barrier on the sole blocking thread waits for queued work to drain.
            tokio::task::spawn_blocking(|| ()).await?;
            assert!(weak.upgrade().is_none(), "model retained after stop");
            Ok(())
        })
}
