use super::*;
use crate::{access::Access, execution::ExecutionContext, scheduler::ExitReason};
use tokio::time::Instant;

fn root(subject: &str) -> ExecutionContext {
    let mut access = Access::default();
    access.subject = subject.into();
    ExecutionContext::root(access)
}

fn subject() -> JsValue {
    js_string!(ExecutionContext::current().access.subject.as_str()).into()
}

#[tokio::test]
async fn registry_handler_preparation_observes_cancellation_and_js_deadline() -> Result<()> {
    for cancel in [true, false] {
        let mut env = JsContextBuilder {
            registry: &Default::default(),
            limits: crate::module::JsLimits {
                execution_timeout: Some(Duration::from_secs(5)),
                ..Default::default()
            },
            canonical_root: None,
            stop: watch::channel(cancel).1,
            execution: root("handler"),
        }
        .build()?;
        let (client, _inbox): (crate::agents::requests::Client, _) = tokio::sync::mpsc::channel(1);
        env.ctx.insert_data(client);
        let mut started = false;
        let result = env
            .execute_handler(
                None,
                |_| {
                    started = true;
                    Ok(ExecutionContext::current())
                },
                async |_, original| {
                    assert!(fiber::active());
                    assert!(original.is_current());
                    assert!(original.deadline().is_some());
                    Ok(())
                },
            )
            .await?;
        assert_eq!(started, !cancel);
        assert_eq!(result.is_some(), !cancel);
    }
    Ok(())
}

#[tokio::test]
async fn cancellation_during_final_poll_discards_the_result() -> Result<()> {
    for source in ["instance", "handler", "scope"] {
        let mut ex = script("");
        let (stop, signal) = watch::channel(false);
        let (shutdown, handler) = watch::channel(false);
        ex.env.ctx.insert_data(signal);
        let result = ex
            .env
            .execute(Some(handler), async move |_| {
                match source {
                    "instance" => stop.send(true).unwrap(),
                    "handler" => shutdown.send(true).unwrap(),
                    _ => ExecutionContext::current().cancel(),
                }
                Ok(())
            })
            .await?;
        assert!(result.is_none(), "{source}");
    }
    Ok(())
}

#[tokio::test]
async fn shared_boa_queue_resumes_under_driver_not_invoker() {
    // Characterize the unsafe case before allowing concurrent callers in one instance.
    for order in ["AB", "BA"] {
        let mut ex = script(&format!(
            r#"
            for (const id of "{order}") {{
                release[id]();
                const trace = await calls[id];
                if (trace !== id + "CCCC") throw Error(trace);
            }}
            if (probe() !== "C") throw Error("stale subject");
        "#
        ));
        ex.env.ctx.insert_data(bindings::Execution(root("C")));
        ex.env
            .ctx
            .register_global_builtin_callable(
                js_string!("probe"),
                0,
                NativeFunction::from_fn_ptr(|_, _, _| Ok(subject())),
            )
            .unwrap();
        ex.env
            .ctx
            .register_global_builtin_callable(
                js_string!("nativeProbe"),
                0,
                NativeFunction::from_async_fn(async |_, _, _| {
                    tokio::task::yield_now().await;
                    Ok(subject())
                }),
            )
            .unwrap();
        ex.env
            .ctx
            .eval(Source::from_bytes(
                r#"
            const calls = {}, release = {};
            async function nested() { return probe(); }
            async function invoke(id) {
                let trace = probe();
                await new Promise(resolve => release[id] = resolve);
                trace += probe();
                trace += await nativeProbe();
                trace += await nested();
                try { await Promise.reject(0); } catch { trace += probe(); }
                return trace;
            }
        "#,
            ))
            .unwrap();
        for id in ["A", "B"] {
            root(id)
                .run(async {
                    ex.env
                        .ctx
                        .eval(Source::from_bytes(&format!("calls.{id} = invoke('{id}')")))
                        .unwrap();
                })
                .await
                .unwrap();
        }
        ex.run().await.unwrap();
    }
}

fn install_hold(ctx: &mut Context) -> (oneshot::Sender<()>, oneshot::Receiver<()>) {
    let (started, entered) = oneshot::channel::<()>();
    let (send, wait) = oneshot::channel::<()>();
    ctx.insert_data((started, wait));
    ctx.register_global_builtin_callable(
        js_string!("hold"),
        0,
        NativeFunction::from_async_fn(async |_, _, ctx| {
            let (started, wait) = *ctx
                .borrow_mut()
                .remove_data::<(oneshot::Sender<()>, oneshot::Receiver<()>)>()
                .unwrap();
            started.send(()).unwrap();
            wait.await.unwrap();
            Ok(JsValue::undefined())
        }),
    )
    .unwrap();
    (send, entered)
}

#[tokio::test]
async fn separate_executors_drop_late_reply_and_finish_peer() {
    for timeout in [false, true] {
        let mut first = script("await hold(); throw Error('late continuation');");
        let (send, entered) = install_hold(&mut first.env.ctx);
        let mut peer = script("if (await nativeProbe() !== 'B') throw Error('wrong owner');");
        peer.env.ctx.insert_data(bindings::Execution(root("B")));
        peer.env
            .ctx
            .register_global_builtin_callable(
                js_string!("nativeProbe"),
                0,
                NativeFunction::from_async_fn(async |_, _, _| Ok(subject())),
            )
            .unwrap();
        let a = root("A").child(timeout.then(|| Instant::now() + Duration::from_millis(100)));
        first.env.ctx.insert_data(bindings::Execution(a.clone()));
        let mut work = std::pin::pin!(first.run());
        tokio::select! {
            result = &mut work => panic!("unexpected completion {result:?}"),
            started = entered => started.unwrap(),
        }
        if !timeout {
            a.cancel();
        }
        let (result, other) = tokio::join!(work, peer.run());
        assert!(matches!(result.unwrap(), ExitReason::Stopped));
        assert!(matches!(other.unwrap(), ExitReason::Completed));
        assert!(send.send(()).is_err());
    }
}

#[tokio::test]
async fn exports_reject_foreign_calls_and_retire_interrupted_session() -> Result<()> {
    let mut ex = script(
        r#"
        let calls = 0;
        export async function tool(input, ctx) {
            ++calls;
            await Promise.resolve();
            return input + ctx.callId + probe();
        }
        export async function afterReady(event) {
            ++calls;
            await Promise.resolve();
            return event.name + probe();
        }
        export function count() { return calls; }
        export async function blocked() {
            const a = new Int32Array(new SharedArrayBuffer(4));
            await Promise.all([Atomics.waitAsync(a,0,0,60000).value, hold()]);
            ++calls;
        }
    "#,
    );
    ex.env.ctx.insert_data(bindings::Execution(root("C")));
    ex.env
        .ctx
        .register_global_builtin_callable(
            js_string!("probe"),
            0,
            NativeFunction::from_fn_ptr(|_, _, _| Ok(subject())),
        )
        .unwrap();
    let (send, entered) = install_hold(&mut ex.env.ctx);
    let queue = Rc::downgrade(&ex.env.jobs);
    let run = ex.env.execute(None, async move |env| {
        let tool = bindings::tool::context(
            &[crate::tools::ContextField::CallId].into(),
            &std::rc::Rc::new(bindings::tool::Call {
                id: "1".into(),
                task: None,
                store: Default::default(),
                scope: crate::execution::ExecutionContext::current(),
            }),
            &mut env.ctx,
        )?
        .unwrap();
        let args = [js_string!("stock").into(), tool];
        let hook = [JsValue::from_json(
            &serde_json::json!({"name":"afterReady"}),
            &mut env.ctx,
        )?];
        let ctx = RefCell::new(&mut env.ctx);
        let mut exports = exports::Exports::load(&ex.module, &env.jobs, &ctx).await?;
        let b = root("B")
            .hook("afterReady", "worker", "afterReady")
            .unwrap();
        assert!(
            root("A")
                .run(exports.call("tool", &args))
                .await
                .unwrap()
                .is_err()
        );
        assert!(
            b.run(exports.call("afterReady", &hook))
                .await
                .unwrap()
                .is_err()
        );
        assert!(
            root("C")
                .run(exports.call("count", &[]))
                .await
                .unwrap()
                .is_err()
        );
        assert_eq!(exports.call("count", &[]).await?, JsValue::from(0));
        assert_eq!(
            exports.call("tool", &args).await?,
            JsValue::from(js_string!("stock1C"))
        );
        assert_eq!(
            exports.call("afterReady", &hook).await?,
            JsValue::from(js_string!("afterReadyC"))
        );
        tokio::select! {
            result = exports.call("blocked", &[]) => panic!("unexpected completion {result:?}"),
            started = entered => started.unwrap(),
        }
        assert!(exports.call("count", &[]).await.is_err());
        Ok(())
    });
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), run).await??,
        Some(())
    );
    assert!(send.send(()).is_err());
    assert!(queue.upgrade().is_none());
    Ok(())
}
