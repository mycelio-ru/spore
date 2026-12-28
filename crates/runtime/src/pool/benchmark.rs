//! Release-only measurements on real scheduled instances. Run this test in isolation.
mod capacity;

use super::*;
use crate::config::ConfigFile;
use boa_engine::{JsResult, JsValue, NativeFunction, js_string};
use std::{cell::Cell, time::Duration};

const COUNT: usize = 100;
const ROUNDS: usize = 20;
const WORK: &str = r#"
    const timer = new Int32Array(new SharedArrayBuffer(4));
    const rounds = Instance.getVar("rounds");
    for (let i = 0; i < rounds; ++i) {
        const mode = await nextStep();
        resumed();
        if (mode === 2) {
            await Channel.get("busy").send(Message.builder().build());
            while (Instance.isRunning()) await Promise.resolve();
            break;
        }
        if (mode === 1) {
            let n = 0;
            for (let j = 0; j < 1000; ++j) n += j;
            if (n !== 499500) throw Error("wrong sum");
        } else if (i + 1 < rounds) {
            const result = await Atomics.waitAsync(timer, 0, 0, 2).value;
            if (result !== "timed-out") throw Error("timer lost");
        }
    }
    await nextStep();
"#;

pub(crate) struct Request {
    id: InstanceId,
    sample: Option<[Duration; 3]>,
    reply: oneshot::Sender<(Instant, u8)>,
}

#[derive(Clone)]
pub(crate) enum Probe {
    Load(mpsc::UnboundedSender<Request>),
    Hold(mpsc::UnboundedSender<capacity::Suspended>),
}

struct Meter {
    requests: mpsc::UnboundedSender<Request>,
    id: InstanceId,
    received: Cell<Option<(Instant, Instant)>>,
    sample: Cell<Option<[Duration; 3]>>,
}

impl Probe {
    pub fn install(self, ctx: &mut boa_engine::Context, id: InstanceId) -> JsResult<()> {
        let requests = match self {
            Probe::Load(tx) => tx,
            Probe::Hold(tx) => return capacity::install(ctx, tx),
        };
        ctx.insert_data(Meter {
            requests,
            id,
            received: Cell::new(None),
            sample: Cell::new(None),
        });
        ctx.register_global_builtin_callable(
            js_string!("nextStep"),
            0,
            NativeFunction::from_async_fn(async |_, _, ctx| {
                let (reply, wait) = oneshot::channel();
                {
                    let ctx = ctx.borrow();
                    let meter = ctx.get_data::<Meter>().unwrap();
                    meter
                        .requests
                        .send(Request {
                            id: meter.id,
                            sample: meter.sample.take(),
                            reply,
                        })
                        .unwrap();
                }
                let (sent, mode) = wait.await.unwrap();
                let received = Instant::now();
                ctx.borrow()
                    .get_data::<Meter>()
                    .unwrap()
                    .received
                    .set(Some((sent, received)));
                Ok(JsValue::from(mode as i32))
            }),
        )?;
        ctx.register_global_builtin_callable(
            js_string!("resumed"),
            0,
            NativeFunction::from_fn_ptr(|_, _, ctx| {
                let resumed = Instant::now();
                let meter = ctx.get_data::<Meter>().unwrap();
                let (sent, received) = meter.received.take().unwrap();
                meter
                    .sample
                    .set(Some([received - sent, resumed - sent, resumed - received]));
                Ok(JsValue::undefined())
            }),
        )
    }
}

fn cpu_time(threads: usize) -> Result<Duration> {
    let mut total = 0;
    let mut count = 0;
    for task in std::fs::read_dir("/proc/self/task")? {
        let path = task?.path();
        let Ok(name) = std::fs::read_to_string(path.join("comm")) else {
            continue;
        };
        if name.starts_with("spore-js-") {
            let stats = std::fs::read_to_string(path.join("schedstat"))?;
            total += stats.split_whitespace().next().unwrap().parse::<u64>()?;
            count += 1;
        }
    }
    anyhow::ensure!(
        count == threads,
        "expected {threads} JS threads, got {count}"
    );
    Ok(Duration::from_nanos(total))
}

#[derive(Clone, Copy, Debug)]
enum Mode {
    Wait,
    Cpu,
    Mixed,
    Busy,
}

async fn measure(mode: Mode, threads: usize) -> Result<[f64; 12]> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("worker.js"), WORK)?;
    let busy = matches!(mode, Mode::Busy);
    let count = COUNT + usize::from(busy);
    let config = toml::from_str::<ConfigFile>(&format!(
        r#"
        [runtime]
        instance_threads={threads}
        [[module]]
        name="worker"
        entrypoint="worker.js"
        [[instance]]
        id="workers"
        module="worker"
        [[instance.vars]]
        rounds={ROUNDS}
        [[instance.scheduler]]
        min={count}
        max={count}
        restart={{policy="never"}}
        [[channel]]
        id="busy"
        capacity=1
        publish=true
    "#
    ))?
    .resolve(dir.path())?;
    let runtime = Runtime::new(config);
    let started = runtime.channel("busy").unwrap();
    let (shutdown, mut stop) = watch::channel(false);
    let (tx, mut requests) = mpsc::unbounded_channel();
    let mut prepared = runtime.prepare(stop.clone()).await?;
    prepared.resources.shared.probe = Some(Probe::Load(tx));
    let run = prepared.run(stop.clone());
    let start = Instant::now();
    let driver = async {
        let mut initial = Vec::with_capacity(count);
        for _ in 0..count {
            initial.push(
                requests
                    .recv()
                    .await
                    .context("worker exited before start")?,
            );
        }
        let startup = start.elapsed();
        if busy {
            initial
                .pop()
                .unwrap()
                .reply
                .send((Instant::now(), 2))
                .unwrap();
            assert!(started.wait_readable(&mut stop).await);
        }
        let mut progress = HashMap::with_capacity(COUNT);
        let mut waiting = Vec::with_capacity(COUNT);
        let mut delays = [(); 3].map(|_| Vec::with_capacity(COUNT * ROUNDS));
        let cpu_start = Instant::now();
        let before = cpu_time(threads)?;
        let start = Instant::now();
        for (i, request) in initial.into_iter().enumerate() {
            let cpu = match mode {
                Mode::Wait => false,
                Mode::Cpu => true,
                Mode::Mixed | Mode::Busy => i % 2 == 0,
            };
            assert!(request.sample.is_none());
            assert!(progress.insert(request.id, (cpu as u8, 0)).is_none());
            request.reply.send((Instant::now(), cpu as u8)).unwrap();
        }
        while waiting.len() < COUNT {
            let request = requests.recv().await.context("worker exited during run")?;
            let (kind, steps) = progress.get_mut(&request.id).unwrap();
            let sample = request.sample.context("missing JS continuation")?;
            assert_eq!(sample[0] + sample[2], sample[1]);
            for (values, time) in delays.iter_mut().zip(sample) {
                values.push(time);
            }
            *steps += 1;
            if *steps == ROUNDS {
                waiting.push(request.reply);
            } else {
                request.reply.send((Instant::now(), *kind)).unwrap();
            }
        }
        let elapsed = start.elapsed();
        let cpu = cpu_time(threads)? - before;
        let busy = cpu.as_secs_f64() / cpu_start.elapsed().as_secs_f64() / threads as f64;
        assert_eq!(delays[0].len(), COUNT * ROUNDS);
        assert!(progress.values().all(|(_, steps)| *steps == ROUNDS));
        shutdown.send(true)?;
        // Keep the final requests pending until runtime cancellation releases their receivers.
        for mut reply in waiting {
            reply.closed().await;
        }
        let mut row = [0.; 12];
        row[0] = startup.as_secs_f64() * 1000.;
        row[1] = elapsed.as_secs_f64() * 1000.;
        row[2] = 100. * busy;
        for (mut samples, out) in delays.into_iter().zip(row[3..].chunks_exact_mut(3)) {
            samples.sort_unstable();
            for (p, value) in [50, 95, 100].into_iter().zip(out) {
                *value = samples[(samples.len() * p).div_ceil(100) - 1].as_secs_f64() * 1e6;
            }
        }
        Ok::<_, anyhow::Error>(row)
    };
    let ((), row) = tokio::try_join!(run, driver)?;
    Ok(row)
}

#[tokio::test]
#[ignore = "release benchmark, run alone with --ignored --nocapture"]
async fn instance_load() -> Result<()> {
    for mode in [Mode::Wait, Mode::Cpu, Mode::Mixed, Mode::Busy] {
        for threads in [1, 2, 4] {
            let mut rows = Vec::new();
            for _ in 0..5 {
                rows.push(
                    tokio::time::timeout(Duration::from_secs(30), measure(mode, threads)).await??,
                );
            }
            let summary: [f64; 12] = std::array::from_fn(|i| {
                rows.sort_unstable_by(|a, b| a[i].total_cmp(&b[i]));
                // Keep the worst stall across all runs. Report medians for the rest.
                rows[if i >= 3 && i % 3 == 2 { 4 } else { 2 }][i]
            });
            println!(
                "{mode:?} threads={threads} ops={} startup_ms elapsed_ms busy_pct ready_us(p50,p95,max) js_us(p50,p95,max) continuation_us(p50,p95,max) {summary:.2?}",
                COUNT * ROUNDS
            );
        }
    }
    Ok(())
}
