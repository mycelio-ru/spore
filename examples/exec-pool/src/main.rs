//! Standalone laboratory for EXEC_POOL. Never run application JS in this probe.
use boa_engine::{Context, JsNativeError, Module, NativeFunction, Script, Source, js_string};
use corosensei::{Coroutine, CoroutineResult, Yielder};
use std::{
    cell::Cell,
    rc::Rc,
    task::{Context as PollContext, Waker},
    thread,
    time::{Duration, Instant},
};

tokio::task_local! { static OWNER: usize; }

type Reply = Result<i32, &'static str>;
type Reader = Coroutine<Reply, usize, ()>;

struct Guard(Rc<Cell<usize>>);
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

fn reader(id: usize, drops: Rc<Cell<usize>>) -> Reader {
    let owner = thread::current().id();
    Coroutine::new(move |y: &Yielder<Reply, usize>, _| {
        let _guard = Guard(drops);
        let mut ctx = Context::default();
        let ptr = std::ptr::from_ref(y);
        ctx.register_global_builtin_callable(
            js_string!("read"),
            0,
            NativeFunction::from_copy_closure(move |_, _, _| {
                assert_eq!(thread::current().id(), owner);
                assert_eq!(OWNER.get(), id);
                // SAFETY: this test function is private to the context on this
                // coroutine's stack. No JS handle, job or context escapes it.
                let reply = unsafe { &*ptr }.suspend(id);
                assert_eq!(OWNER.get(), id);
                assert_eq!(thread::current().id(), owner);
                match reply {
                    Ok(n) => Ok(n.into()),
                    Err(reason) => Err(JsNativeError::error().with_message(reason).into()),
                }
            }),
        )
        .unwrap();
        let result = ctx
            .eval(Source::from_bytes(
                r#"
            let calls = 0, reaction = 0;
            Promise.resolve().then(() => reaction++);
            const task = {get status() { calls++; return read(); }};
            (function () {
                const saved = { n: 17 };
                let answer;
                try { answer = task.status; }
                catch (e) { answer = e.message; }
                if (saved.n !== 17 || calls !== 1 || reaction !== 0) throw Error();
                return answer;
            })()
        "#,
            ))
            .unwrap();
        ctx.run_jobs().unwrap();
        assert_eq!(
            ctx.eval(Source::from_bytes("reaction"))
                .unwrap()
                .as_number(),
            Some(1.0)
        );
        assert_eq!(
            result.display().to_string().trim_matches('"'),
            match id {
                1 => "42",
                2 => "cancel",
                3 => "deadline",
                4 => "failure",
                _ => unreachable!(),
            }
        );
    })
}

async fn check() {
    let drops = Rc::new(Cell::new(0));
    let mut pending = std::collections::BTreeMap::new();
    for id in 1..=5 {
        let mut fiber = reader(id, drops.clone());
        let yielded = OWNER.sync_scope(id, || fiber.resume(Ok(0)));
        assert!(matches!(yielded, CoroutineResult::Yield(key) if key==id));
        assert!(OWNER.try_with(|_| ()).is_err());
        pending.insert(id, fiber);
    }
    // A reply cannot be produced until the second context runs on this thread.
    let answer = OWNER.sync_scope(6, || {
        let mut peer = Context::default();
        peer.register_global_builtin_callable(
            js_string!("collect"),
            0,
            NativeFunction::from_fn_ptr(|_, _, _| {
                assert_eq!(OWNER.get(), 6);
                boa_gc::force_collect();
                Ok(().into())
            }),
        )
        .unwrap();
        peer.eval(Source::from_bytes(
            "let value; Promise.resolve().then(()=>{collect(); value=6*7})",
        ))
        .unwrap();
        peer.run_jobs().unwrap();
        peer.eval(Source::from_bytes("value"))
            .unwrap()
            .as_number()
            .unwrap() as i32
    });
    let mut finish = |id, reply| {
        let Some(mut fiber) = pending.remove(&id) else {
            return false;
        };
        assert!(matches!(
            OWNER.sync_scope(id, || fiber.resume(reply)),
            CoroutineResult::Return(())
        ));
        true
    };
    let (cancel, cancelled) = tokio::sync::oneshot::channel::<()>();
    cancel.send(()).unwrap();
    let reply = tokio::select! {
        _=cancelled => Err("cancel"),
        _=std::future::pending::<()>()=>Ok(answer),
    };
    assert!(finish(2, reply));
    assert!(finish(1, Ok(answer)));
    assert!(finish(4, Err("failure")));
    let (late, wait) = tokio::sync::oneshot::channel::<i32>();
    let mut wait = std::pin::pin!(wait);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(2), &mut wait)
            .await
            .is_err()
    );
    assert!(finish(3, Err("deadline")));
    late.send(answer).unwrap();
    assert!(!finish(3, Ok(wait.await.unwrap())));
    assert!(!finish(2, Ok(answer)));
    assert_eq!(drops.get(), 4);
    OWNER.sync_scope(5, || drop(pending));
    assert_eq!(drops.get(), 5);
    boa_gc::force_collect();
    println!("getter, GC, task-local, promises, errors and suspended drop OK");
}

// B is ready at A's first mark. Poll B at the first opportunity, even if A already finished.
fn fairness(kind: &str, budget: u32) -> (usize, Duration, Duration) {
    type Marks = Rc<Cell<(Option<Instant>, Option<Instant>)>>;
    let mut ctx = Context::default();
    let marks = Marks::default();
    ctx.insert_data(marks.clone());
    let blocking = kind == "native";
    ctx.register_global_builtin_callable(
        js_string!("mark"),
        0,
        NativeFunction::from_copy_closure(move |_, _, ctx| {
            let marks = ctx.get_data::<Marks>().unwrap();
            let (start, end) = marks.get();
            assert!(end.is_none());
            if start.is_some() {
                marks.set((start, Some(Instant::now())));
            } else {
                marks.set((Some(Instant::now()), None));
                if blocking {
                    thread::sleep(Duration::from_millis(5));
                }
            }
            Ok(().into())
        }),
    )
    .unwrap();
    let body = if blocking {
        "mark(); mark();"
    } else {
        "mark(); for(let i=0;i<100000;i++){} mark();"
    };
    let mut polls = 0;
    let mut delay = None;
    let mut peer = Context::default();
    let probe = Script::parse(Source::from_bytes("1+1"), None, &mut peer).unwrap();
    let mut work = std::pin::pin!(async {
        match kind {
            "export" | "native" => {
                let src = format!("export function run(){{{body}}}");
                let m = Module::parse(Source::from_bytes(src.as_bytes()), None, &mut ctx).unwrap();
                let _promise = m.load_link_evaluate(&mut ctx);
                ctx.run_jobs().unwrap();
                let run = m.get_value(js_string!("run"), &mut ctx).unwrap();
                ctx.register_global_property(js_string!("run"), run, Default::default())
                    .unwrap();
                let script = Script::parse(Source::from_bytes("run()"), None, &mut ctx).unwrap();
                script
                    .evaluate_async_with_budget(&mut ctx, budget)
                    .await
                    .unwrap();
            }
            "module" => {
                let m = Module::parse(Source::from_bytes(body), None, &mut ctx).unwrap();
                let _promise = m.load_link_evaluate(&mut ctx);
                ctx.run_jobs().unwrap();
            }
            "promise" => {
                let src = format!("Promise.resolve().then(()=>{{{body}}})");
                ctx.eval(Source::from_bytes(src.as_bytes())).unwrap();
                ctx.run_jobs().unwrap();
            }
            _ => unreachable!(),
        }
    });
    let mut cx = PollContext::from_waker(Waker::noop());
    loop {
        polls += 1;
        let done = work.as_mut().poll(&mut cx).is_ready();
        if delay.is_none()
            && let (Some(start), end) = marks.get()
        {
            delay = Some(start.elapsed());
            assert_eq!(end.is_none(), kind == "export", "{kind}, budget={budget}");
            assert_eq!(probe.evaluate(&mut peer).unwrap().as_number(), Some(2.));
        }
        if done {
            break;
        }
    }
    let (start, end) = marks.get();
    (polls, delay.unwrap(), end.unwrap() - start.unwrap())
}

fn latency() {
    const RUNS: usize = 31;
    for kind in ["export", "native", "module", "promise"] {
        let budgets: &[u32] = if matches!(kind, "module" | "promise") {
            &[0]
        } else {
            &[256, 1024, 4096, 16384]
        };
        for &budget in budgets {
            let (polls, _, _) = fairness(kind, budget);
            let mut delays = Vec::new();
            let mut spans = Vec::new();
            for _ in 0..RUNS {
                let (count, delay, span) = fairness(kind, budget);
                assert_eq!(count, polls);
                delays.push(delay);
                spans.push(span);
            }
            delays.sort_unstable();
            spans.sort_unstable();
            println!(
                "{kind} budget={budget} polls={polls} B p50={}us p95={}us max={}us A p50={}us",
                delays[RUNS / 2].as_micros(),
                delays[RUNS * 95 / 100].as_micros(),
                delays[RUNS - 1].as_micros(),
                spans[RUNS / 2].as_micros()
            );
        }
    }
}

#[cfg(feature = "database")]
mod surreal;

fn main() {
    match std::env::args().nth(1).as_deref() {
        #[cfg(feature = "database")]
        Some("db") => {
            return tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(surreal::run());
        }
        Some("latency") => return latency(),
        Some("capacity") => return load::capacity(),
        Some("load") => {
            load::switches();
            load::placement();
            return load::run();
        }
        None => {}
        _ => panic!("expected latency, load, capacity or db (feature database)"),
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
        check().await;
        for kind in ["export", "module", "promise"] {
            let (polls, wait, _) = fairness(kind, 4096);
            println!("{kind}: polls={polls}, peer waited {wait:?}");
        }
    });
}
mod load;
