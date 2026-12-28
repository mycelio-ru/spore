use super::*;
use std::time::{Duration, Instant};

fn kib(path: &str, key: &str) -> usize {
    let status = std::fs::read_to_string(path).unwrap();
    status
        .lines()
        .find(|s| s.starts_with(key))
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap()
}

pub fn capacity() {
    let drops = Rc::new(Cell::new(0));
    let mut fibers = Vec::new();
    let start = Instant::now();
    for n in 1..=10000 {
        let mut f = reader(1, drops.clone());
        assert!(matches!(
            OWNER.sync_scope(1, || f.resume(Ok(0))),
            CoroutineResult::Yield(1)
        ));
        fibers.push(f);
        if n % 100 == 0 {
            let rss = kib("/proc/self/status", "VmRSS:");
            let stop =
                rss > 5 * 1024 * 1024 || kib("/proc/meminfo", "MemAvailable:") < 3 * 1024 * 1024;
            if [100, 1000, 10000].contains(&n) || stop {
                println!(
                    "{n} waiting, RSS {rss} KiB, VM {} KiB, elapsed {:?}",
                    kib("/proc/self/status", "VmSize:"),
                    start.elapsed()
                );
            }
            if stop {
                break;
            }
        }
    }
    let count = fibers.len();
    OWNER.sync_scope(1, || drop(fibers));
    assert_eq!(drops.get(), count);
    println!("released {count} stacks");
}

pub fn switches() {
    let mut f = Coroutine::new(|y, ()| {
        loop {
            y.suspend(())
        }
    });
    let start = Instant::now();
    for _ in 0..1_000_000 {
        assert!(matches!(f.resume(()), CoroutineResult::Yield(())));
    }
    println!(
        "resume + suspend, ns/pair: {:.1}",
        start.elapsed().as_secs_f64() * 1000.
    );
}

const COUNT: usize = 100;
const ROUNDS: usize = 20;
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Wait,
    Cpu,
    Mixed,
}

fn worker(
    n: usize,
    mode: Mode,
    barrier: std::sync::Arc<std::sync::Barrier>,
) -> (Duration, Vec<Duration>, Duration) {
    let mut fibers = Vec::new();
    for index in 0..n {
        let mut js = Context::default();
        let script = Script::parse(
            Source::from_bytes("(()=>{let n=0; for(let i=0;i<1000;i++) n+=i; return n})()"),
            None,
            &mut js,
        )
        .unwrap();
        let cpu = mode == Mode::Cpu || (mode == Mode::Mixed && index % 2 == 0);
        let mut f = Coroutine::new(move |y, ()| {
            y.suspend(());
            for _ in 0..ROUNDS {
                if cpu {
                    assert_eq!(script.evaluate(&mut js).unwrap().as_number(), Some(499500.));
                }
                y.suspend(());
            }
        });
        assert!(matches!(f.resume(()), CoroutineResult::Yield(())));
        fibers.push((f, cpu));
    }
    barrier.wait();
    let start = Instant::now();
    let mut next = vec![start; n];
    let mut rounds = vec![0; n];
    let mut delay = Vec::with_capacity(n * ROUNDS);
    let mut busy = Duration::ZERO;
    while delay.len() < n * ROUNDS {
        let mut earliest = None;
        for (i, (fiber, cpu)) in fibers.iter_mut().enumerate() {
            if rounds[i] == ROUNDS {
                continue;
            }
            let now = Instant::now();
            if now >= next[i] {
                delay.push(now - next[i]);
                assert!(matches!(fiber.resume(()), CoroutineResult::Yield(())));
                busy += now.elapsed();
                rounds[i] += 1;
                next[i] = Instant::now()
                    + if *cpu {
                        Duration::ZERO
                    } else {
                        Duration::from_millis(2)
                    };
            }
            if rounds[i] < ROUNDS {
                earliest = Some(next[i].min(earliest.unwrap_or(next[i])));
            }
        }
        if let Some(t) = earliest {
            thread::sleep(t.saturating_duration_since(Instant::now()));
        }
    }
    assert!(rounds.iter().all(|&r| r == ROUNDS));
    (busy, delay, start.elapsed())
}

pub fn run() {
    for mode in [Mode::Wait, Mode::Cpu, Mode::Mixed] {
        for threads in [1, 2, 4] {
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(threads));
            let workers: Vec<_> = (0..threads)
                .map(|_| {
                    let b = barrier.clone();
                    thread::spawn(move || worker(COUNT / threads, mode, b))
                })
                .collect();
            let mut delays = Vec::new();
            let mut elapsed = Duration::ZERO;
            let mut busy = Duration::ZERO;
            for w in workers {
                let (work, samples, time) = w.join().unwrap();
                busy += work;
                elapsed = elapsed.max(time);
                delays.extend(samples);
            }
            assert_eq!(delays.len(), COUNT * ROUNDS);
            delays.sort_unstable();
            println!(
                "{mode:?} threads={threads} duration={:.2}ms busy={:.1}% p95={}us max={}us",
                elapsed.as_secs_f64() * 1000.,
                busy.as_secs_f64() / elapsed.as_secs_f64() / threads as f64 * 100.,
                delays[delays.len() * 95 / 100].as_micros(),
                delays.last().unwrap().as_micros()
            );
        }
    }
}

// Compare two placements of the same extra 20 CPU tasks. Existing tasks stay pinned.
pub fn placement() {
    for balance in [false, true] {
        let b = std::sync::Arc::new(std::sync::Barrier::new(2));
        let workers: Vec<_> = [40, 0]
            .into_iter()
            .map(|base| {
                let (send, recv) = std::sync::mpsc::channel::<usize>();
                let (report, stats) = std::sync::mpsc::channel();
                let b = b.clone();
                let handle = thread::spawn(move || {
                    let mut ctx = Context::default();
                    let script = Script::parse(
                        Source::from_bytes("for(let i=0;i<1000;i++){}"),
                        None,
                        &mut ctx,
                    )
                    .unwrap();
                    let mut step = || {
                        script.evaluate(&mut ctx).unwrap();
                    };
                    let start = Instant::now();
                    for _ in 0..base {
                        step()
                    }
                    report
                        .send(if base == 0 {
                            Duration::ZERO
                        } else {
                            start.elapsed()
                        })
                        .unwrap();
                    let count = base + recv.recv().unwrap();
                    b.wait();
                    let start = Instant::now();
                    for _ in 0..count * ROUNDS {
                        step()
                    }
                    (count, start.elapsed())
                });
                (send, stats, handle)
            })
            .collect();
        let mut pressure: Vec<_> = workers
            .iter()
            .map(|(_, stats, _)| stats.recv().unwrap())
            .collect();
        let cost = pressure[0] / 40;
        let mut add = [0; 2];
        for i in 0..20 {
            let index = if balance {
                usize::from(pressure[1] < pressure[0])
            } else {
                i % 2
            };
            add[index] += 1;
            pressure[index] += cost;
        }
        if balance {
            assert_eq!(add, [0, 20])
        }
        for (i, (send, _, _)) in workers.iter().enumerate() {
            send.send(add[i]).unwrap()
        }
        let result: Vec<_> = workers
            .into_iter()
            .map(|(_, _, h)| h.join().unwrap())
            .collect();
        println!("balanced={balance} work units and times {result:?}");
    }
}
