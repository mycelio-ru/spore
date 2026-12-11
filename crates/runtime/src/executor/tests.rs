use super::*;
use boa_engine::{JsValue, NativeFunction, js_string};
use std::{cell::RefCell, time::Duration};
use tokio::sync::oneshot;

fn script(code: &str) -> Executor {
    let jobs = Rc::new(Jobs::default());
    let mut ctx = Context::builder()
        .job_executor(jobs.clone())
        .build()
        .unwrap();
    let module = Module::parse(Source::from_bytes(code), None, &mut ctx).unwrap();
    Executor { ctx, jobs, module }
}

#[tokio::test]
async fn rust_promise_resumes_its_owner_once_after_peer_runs() {
    type Trace = Rc<RefCell<Vec<&'static str>>>;
    let trace = Trace::default();
    let (release, wait) = oneshot::channel::<i32>();
    let mut reader =
        script("const saved = 17; if (await waitForPeer() !== saved) throw Error(); resumed();");
    reader.ctx.insert_data(trace.clone());
    reader.ctx.insert_data(wait);
    reader
        .ctx
        .register_global_builtin_callable(
            js_string!("waitForPeer"),
            0,
            NativeFunction::from_async_fn(async |_, _, ctx| {
                let wait = {
                    let mut ctx = ctx.borrow_mut();
                    ctx.get_data::<Trace>()
                        .unwrap()
                        .borrow_mut()
                        .push("waiting");
                    ctx.remove_data::<oneshot::Receiver<i32>>().unwrap()
                };
                Ok(wait.await.unwrap().into())
            }),
        )
        .unwrap();
    reader
        .ctx
        .register_global_builtin_callable(
            js_string!("resumed"),
            0,
            NativeFunction::from_fn_ptr(|_, _, ctx| {
                ctx.get_data::<Trace>()
                    .unwrap()
                    .borrow_mut()
                    .push("resumed");
                Ok(JsValue::undefined())
            }),
        )
        .unwrap();

    let mut peer = script("release();");
    peer.ctx.insert_data(trace.clone());
    peer.ctx.insert_data(release);
    peer.ctx
        .register_global_builtin_callable(
            js_string!("release"),
            0,
            NativeFunction::from_fn_ptr(|_, _, ctx| {
                ctx.get_data::<Trace>().unwrap().borrow_mut().push("peer");
                ctx.remove_data::<oneshot::Sender<i32>>()
                    .unwrap()
                    .send(17)
                    .unwrap();
                Ok(JsValue::undefined())
            }),
        )
        .unwrap();

    let reader = reader.run();
    tokio::pin!(reader);
    assert!(futures_util::poll!(&mut reader).is_pending());
    assert_eq!(*trace.borrow(), ["waiting"]);
    peer.run().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), reader)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*trace.borrow(), ["waiting", "peer", "resumed"]);
}

#[test]
fn debugger_statement_continues_in_the_same_eval() {
    let result = Context::default()
        .eval(Source::from_bytes("let steps = 1; debugger; ++steps;"))
        .unwrap();
    assert_eq!(result, JsValue::from(2));
}

#[tokio::test]
async fn boa_timeout_wakes_a_pending_module() {
    let task = script(
        r#"
        const words = new Int32Array(new SharedArrayBuffer(4));
        if (await Atomics.waitAsync(words, 0, 0, 1).value !== "timed-out") throw Error();
    "#,
    );
    tokio::time::timeout(Duration::from_secs(2), task.run())
        .await
        .unwrap()
        .unwrap();
}
