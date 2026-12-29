use super::*;
use futures_util::{StreamExt, stream::FuturesUnordered};

type Trace = Rc<RefCell<Vec<&'static str>>>;

fn measured(code: &str, trace: Trace, label: &'static str) -> Executor {
    let mut ex = script(code);
    ex.env.ctx.insert_data(trace);
    ex.env
        .ctx
        .register_global_builtin_callable(
            js_string!("mark"),
            0,
            NativeFunction::from_copy_closure(move |_, _, ctx| {
                ctx.get_data::<Trace>().unwrap().borrow_mut().push(label);
                if let Some(started) = ctx.remove_data::<oneshot::Sender<()>>() {
                    started.send(()).unwrap();
                }
                Ok(JsValue::undefined())
            }),
        )
        .unwrap();
    ex
}

async fn progress(code: &str, export: bool) -> Result<Vec<&'static str>> {
    let trace = Trace::default();
    let mut first = measured(code, trace.clone(), "A");
    let peer = measured("mark();", trace.clone(), "B");
    let (tx, started) = oneshot::channel::<()>();
    first.env.ctx.insert_data(tx);
    let mut active = FuturesUnordered::new();
    for (ex, wait) in [(first, None), (peer, Some(started))] {
        active.push(async move {
            if let Some(wait) = wait {
                wait.await?;
            } else if export {
                let value = ex
                    .call_json("work", &serde_json::Value::Null, |_| Ok(None))
                    .await?;
                assert_eq!(value, Some(true.into()));
                return Ok::<_, anyhow::Error>(());
            }
            assert_eq!(run(ex).await?, ExitReason::Completed);
            Ok(())
        });
    }
    while let Some(done) = active.next().await {
        done?;
    }
    Ok(trace.take())
}

#[tokio::test]
async fn peer_progress_inside_js_work() -> Result<()> {
    let body = "mark(); for(let i=0;i<100000;i++){} mark();";
    let export = format!("export function work(){{{body} return true;}}");
    let reaction = format!("await Promise.resolve().then(()=>{{{body}}});");
    let chain = r#"
        async function work() {
            mark();
            for(let i=0;i<512;i++) await Promise.resolve();
            mark();
        }
        await work();
    "#;
    assert_eq!(progress(&export, true).await?, ["A", "B", "A"]);
    assert_eq!(progress(body, false).await?, ["A", "A", "B"]);
    assert_eq!(progress(&reaction, false).await?, ["A", "A", "B"]);
    assert_eq!(progress(chain, false).await?, ["A", "B", "A"]);
    Ok(())
}

#[tokio::test]
async fn yielding_preserves_job_order_and_exceptions() -> Result<()> {
    let code = r#"
        const order = [], error = new Error("expected");
        mark();
        const a = Promise.resolve().then(() => {
            order.push("first");
            Promise.resolve().then(() => order.push("nested"));
            throw error;
        }).catch(e => {
            if (e !== error) throw Error("changed error");
            order.push("caught");
        });
        const b = Promise.resolve().then(() => order.push("second"));
        await Promise.all([a, b]);
        if (order.join() !== "first,second,nested,caught") throw Error(order.join());
        mark();
    "#;
    assert_eq!(progress(code, false).await?, ["A", "B", "A"]);
    let err = run(script(
        "await Promise.resolve().then(() => { throw Error('after yield'); });",
    ))
    .await
    .unwrap_err();
    assert!(err.to_string().contains("after yield"), "{err:#}");
    Ok(())
}

#[tokio::test]
async fn native_batches_allow_a_peer_without_running_local_microtasks() -> Result<()> {
    for (capability, body) in [
        (
            "bytes",
            r#"
            const bytes = new Uint8Array(131077);
            bytes[1] = 8; bytes[131075] = 9;
            const view = bytes.subarray(1, 131076);
            Object.defineProperty(view, "buffer", {get(){ throw Error("getter"); }});
            mark();
            const copy = Bytes.copyFrom(view);
            mark();
            bytes.fill(0);
            const out = copy.toUint8Array();
            if (out.length !== 131075 || out[0] !== 8 || out[131074] !== 9) throw Error("offset");
        "#,
        ),
        (
            "bytes",
            r#"
            const bytes = new Uint8Array(new SharedArrayBuffer(65540));
            bytes[1] = 9; bytes[65537] = 8;
            mark();
            const copy = Bytes.copyFrom(bytes.subarray(1,65538));
            mark();
            const out = copy.toUint8Array();
            if (out.length !== 65537 || out[0] !== 9 || out[65536] !== 8) throw Error("shared offset");
        "#,
        ),
        (
            "tensor",
            r#"
            const values = new Float32Array(2052);
            values[1] = -0; values[2050] = 1.25;
            mark();
            const t = Tensor.fromTypedArray(values.subarray(1,2051), [2050]);
            mark();
            values.fill(0);
            const out = t.toTypedArray();
            if (!Object.is(out[0], -0) || out[2049] !== 1.25) throw Error("float snapshot");
        "#,
        ),
        (
            "database",
            r#"
            const input = new Float64Array(1030);
            input[1028] = 123.25;
            mark();
            const id = DatabaseValue.recordId("sample", input.subarray(2, 1029));
            mark();
            if (!id.toString().includes("123.25")) throw Error("numeric key");
            input[1028] = NaN;
            try { DatabaseValue.recordId("sample", input); throw Error("NaN accepted"); }
            catch (e) { if (!(e instanceof TypeError)) throw e; }
        "#,
        ),
        (
            "codec",
            r#"
            const rows = Array.from({length: 40}, (_, i) => ({i, values:[true, null, -0]}));
            mark();
            const bytes = Codec.marshal({rows, ["__proto__"]: 7});
            const data = Codec.unmarshal(bytes);
            mark();
            if (data.rows[39].i !== 39 || !Object.is(data.rows[0].values[2], -0) ||
                data.__proto__ !== 7 || Object.getPrototypeOf(data) !== Object.prototype)
                throw Error("JSON round trip");
            rows.push(rows[0]);
            try { Codec.marshal(rows); throw Error("alias accepted"); }
            catch(e) { if (!(e instanceof TypeError)) throw e; }
        "#,
        ),
        (
            "metric",
            r#"
            const registry = Metric.createRegistry();
            let visits = 0;
            const reader = registry.collector({
                descriptors: [{name:"probe", help:"test", labelNames:["id"]}],
                collect() {
                    const metrics = Array.from({length:130}, (_, i) => ({
                        labels:{id:String(i)},
                        get value() {
                            if (visits++ !== i) throw Error("out of order");
                            if (i === 0 || i === 129) mark();
                            return i;
                        }
                    }));
                    return [{name:"probe", help:"test", type:"gauge", metrics}];
                }
            });
            const result = reader.collect();
            if (visits !== 130 || changed) throw Error("interleaved callback");
            const text = Metric.encode(await result, "text");
            if (!text.includes('probe{id="129"} 129')) throw Error("bad metric");
        "#,
        ),
    ] {
        let code = format!(
            r#"
            let changed = false;
            Promise.resolve().then(() => {{ changed = true; }});
            {body}
            if ("{capability}" !== "metric" && changed) throw Error("interleaved microtask");
        "#
        );
        for cancel in [false, true] {
            let mut ex = script(&code);
            let scope = execution(&ex.env.ctx).clone();
            bindings::register(
                &mut ex.env.ctx,
                &Default::default(),
                bindings::ChannelAccess {
                    id: crate::instance::InstanceId::next(),
                    channels: Default::default(),
                },
                Default::default(),
                &toml::from_str(&format!("capabilities=['{capability}']"))?,
            )
            .map_err(|e| e.into_erased(&mut ex.env.ctx))?;
            let marks = track_calls(&mut ex);
            let mut work = Box::pin(ex.run_worker(None, None));
            poll_until(work.as_mut(), || marks.get() > 0).await;
            assert_eq!(marks.get(), 1, "{capability}");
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
                },
                "{capability}"
            );
            assert_eq!(marks.get(), if cancel { 1 } else { 2 }, "{capability}");
        }
    }
    Ok(())
}
