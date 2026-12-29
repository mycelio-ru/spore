use anyhow::{Context, Result};
use runtime::{PreparedRuntime, signal_processor::Value};
use server::{Builder, config::ConfigFile};
use std::{
    path::{Path, PathBuf},
    process::Command,
};
use tokio::sync::watch;

async fn prepare(dir: &Path, config: &str) -> Result<PreparedRuntime> {
    let config = toml::from_str::<ConfigFile>(config)?.resolve(dir)?;
    let (_stop, signal) = watch::channel(false);
    Builder::new(config)
        .prepare(signal)
        .await
        .map_err(anyhow::Error::from)
}

fn processor(id: &str, path: &str, params: &str) -> String {
    format!("[[signal-processor]]\nid='{id}'\npath='{path}'\n[signal-processor.params]\n{params}\n")
}

fn build_plugin(package: &str, example: Option<&str>) -> Result<PathBuf> {
    build_plugin_with(package, example, &[])
}

fn build_plugin_with(package: &str, example: Option<&str>, args: &[&str]) -> Result<PathBuf> {
    let name = example.unwrap_or(package);
    let mut cargo = Command::new(env!("CARGO"));
    cargo.current_dir(env!("CARGO_MANIFEST_DIR")).args([
        "build",
        "--locked",
        "--offline",
        "-p",
        package,
        "--message-format=json",
    ]);
    if let Some(example) = example {
        cargo.args(["--example", example]);
    } else {
        cargo.arg("--lib");
    }
    let output = cargo.args(args).output()?;
    anyhow::ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for line in String::from_utf8(output.stdout)?.lines() {
        let artifact: serde_json::Value = serde_json::from_str(line)?;
        if artifact["reason"] == "compiler-artifact" && artifact["target"]["name"] == name {
            return Ok(PathBuf::from(
                artifact["filenames"][0]
                    .as_str()
                    .context("missing cdylib")?,
            ));
        }
    }
    anyhow::bail!("Cargo did not produce {name}")
}

#[tokio::test]
async fn one_rust_cdylib_serves_two_independent_configured_instances() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let probe = build_plugin("signal-processor-abi", Some("dsp_probe"))?;
    let file = probe.file_name().unwrap().to_str().unwrap();
    std::fs::copy(&probe, dir.path().join(file))?;
    let config = processor("one", file, "gain=9007199254740993") + &processor("two", file, "");
    let mut runtime = prepare(dir.path(), &config).await?;
    let one = runtime.signal_processor("one").unwrap();
    assert_eq!(one.get("initial")?, Value::Integer(9007199254740993));
    assert_eq!(one.get("gain")?, Value::Real(1.0));
    one.set("gain", &Value::Real(3.5))?;
    assert_eq!(one.get("gain")?, Value::Real(3.5));
    assert!(one.set("initial", &Value::Integer(0)).is_err());
    assert!(one.set("gain", &Value::Integer(3)).is_err());
    assert!(one.get("unknown").is_err());
    let two = runtime.signal_processor("two").unwrap();
    assert_eq!(two.get("initial")?, Value::Integer(0));
    assert_eq!(two.get("gain")?, Value::Real(1.0));
    Ok(())
}

#[cfg(unix)]
fn build_c_plugin(dir: &Path, file: &str, source: &str, missing_init: bool) -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut cc = Command::new("cc");
    cc.args([
        "-std=c11",
        "-shared",
        "-pthread",
        "-fPIC",
        "-Werror=incompatible-pointer-types",
        "-I",
    ])
    .arg(root.join("../signal/processor/abi/include"));
    if missing_init {
        cc.arg("-DNO_ENTRY");
    }
    let output = cc
        .arg(root.join("tests/fixtures/dsp").join(source))
        .arg("-o")
        .arg(dir.join(file))
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[cfg(unix)]
fn check_layout(library: &libloading::Library) -> Result<()> {
    use signal_processor_abi::*;
    use std::mem::{align_of, offset_of, size_of};
    macro_rules! layout {
        ($($ty:ty),+) => { [$(size_of::<$ty>(), align_of::<$ty>()),+] };
    }
    let sizes = layout!(
        SporeScalar,
        SporeValue,
        SporeParam,
        SporeProperty,
        SporeMode,
        SporePort,
        SporeDescriptor,
        SporeBlockInfo,
        SporeReadBlock,
        SporeWriteBlock,
        SporeBinding,
        SporeInterest,
        SporeHostApi,
        SporeDspApi
    );
    let offsets = [
        offset_of!(SporeDspApi, descriptor),
        offset_of!(SporeDspApi, set),
        offset_of!(SporeHostApi, wait),
        offset_of!(SporeBlockInfo, lost_frames),
    ];
    unsafe {
        let c_layout =
            library.get::<extern "C" fn(*mut usize) -> *const usize>(c"fixture_layout")?;
        let mut count = 0;
        let array = c_layout(&mut count);
        assert_eq!(count, sizes.len() + offsets.len());
        let values = std::slice::from_raw_parts(array, count);
        assert_eq!(values[..sizes.len()], sizes);
        assert_eq!(values[sizes.len()..], offsets);
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn c_abi_validates_before_create_and_rolls_back_partial_startup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = "fixture.so";
    build_c_plugin(dir.path(), file, "contract.c", false)?;
    build_c_plugin(dir.path(), "missing.so", "contract.c", true)?;
    let library = unsafe { libloading::Library::new(dir.path().join(file))? };
    check_layout(&library)?;
    // These private symbols belong to our C test fixture.
    let mode = unsafe { library.get::<extern "C" fn(i32)>(c"fixture_mode")? };
    let inits = unsafe { library.get::<extern "C" fn() -> i32>(c"fixture_inits")? };
    let creates = unsafe { library.get::<extern "C" fn() -> i32>(c"fixture_creates")? };
    let destroys = unsafe { library.get::<extern "C" fn() -> i32>(c"fixture_destroys")? };
    let good = processor("a", file, "label='Радио'");
    for (n, diagnostic) in [
        (1, "API size"),
        (2, "ABI 765"),
        (3, "invalid table"),
        (4, "lifecycle"),
        (5, "array"),
        (6, "port name"),
        (7, "descriptor size"),
        (8, "requires get"),
    ] {
        mode(n);
        let err = prepare(dir.path(), &good)
            .await
            .err()
            .expect("bad ABI accepted");
        let text = format!("{err:#}");
        assert!(
            text.contains("signal-processor 'a'") && text.contains(diagnostic),
            "{text}"
        );
    }
    mode(0);
    for (params, diagnostic) in [
        ("", "missing required"),
        ("label=4", "expected type"),
        ("label='a'\nextra=1", "unknown startup"),
        ("label='a'\ngain=3.0", "allowed list"),
        ("label='a'\ngain=1.0", "minimum"),
        ("label=['a']", "expected a boolean"),
    ] {
        let err = prepare(dir.path(), &processor("a", file, params))
            .await
            .err()
            .expect("invalid params accepted");
        assert!(format!("{err:#}").contains(diagnostic), "{err:#}");
    }
    assert_eq!(creates(), 0);
    let mut runtime = prepare(dir.path(), &good).await?;
    let proc = runtime.signal_processor("a").unwrap();
    let port = &proc.descriptor().inputs["iq"];
    assert!(port.required);
    assert_eq!(port.modes[0].full_scale, 128.0);
    assert_eq!(
        port.modes[0].layout,
        signal_processor_abi::SPORE_LAYOUT_INTERLEAVED
    );
    assert_eq!((port.modes[1].format, port.modes[1].layout), (9999, 987));
    assert_eq!(
        proc.get("label")?,
        Value::String(std::ffi::CString::new("Радио")?)
    );
    drop(runtime);
    assert_eq!((creates(), destroys()), (1, 1));
    std::os::unix::fs::symlink(file, dir.path().join("alias.so"))?;
    let before = inits();
    let err = prepare(
        dir.path(),
        &(good.clone() + &processor("b", "alias.so", "label='reject'")),
    )
    .await
    .err()
    .unwrap();
    let text = format!("{err:#}");
    assert!(
        text.contains("'b'") && text.contains("fixture rejected startup values"),
        "{text}"
    );
    assert_eq!(inits(), before + 1, "same library initialized twice");
    assert_eq!((creates(), destroys()), (3, 2));
    for (config, diagnostic) in [
        (good.clone() + &good, "duplicate signal-processor"),
        (
            processor("a", "missing.so", ""),
            "missing DSP entry point init",
        ),
        (processor("a", "absent.so", ""), "absent.so"),
        (processor("a", "", ""), "path must be nonempty"),
    ] {
        let err = prepare(dir.path(), &config).await.err().unwrap();
        assert!(format!("{err:#}").contains(diagnostic), "{err:#}");
    }
    Ok(())
}

#[cfg(unix)]
mod streams {
    use super::*;
    use channel::{Buffer, Channel, Fanout, Operation};
    use runtime::signal_processor::{PortBinding, ReadId, SignalProcessor, Stream, StreamQueue};
    use signal::stream::{BlockPool, StreamBlock};
    use signal_processor_abi::*;
    use std::{collections::BTreeMap, sync::Arc, time::Duration};
    use tokio::time::{sleep, timeout};

    const LIMIT: Duration = Duration::from_secs(3);

    fn stream(format: u32, capacity: usize, count: usize) -> (Arc<Stream>, Arc<StreamQueue>) {
        let mode = SporeMode {
            format,
            channels: 1,
            sample_rate_hz: 48000.,
            layout: SPORE_LAYOUT_INTERLEAVED,
            scale: SPORE_SCALE_ANY,
            zero_code: 0.,
            full_scale: 0.,
        };
        let pool = BlockPool::new(mode, 2, count).unwrap();
        let ch = Arc::new(Channel::new(Buffer::Block(capacity)));
        (
            Stream::new(
                ch.clone(),
                pool,
                9007199254740993,
                (mode.kind() == Some(SPORE_IQ)).then_some(123.),
            )
            .unwrap(),
            ch,
        )
    }

    fn bindings(input: &Arc<Stream>, output: &Arc<Stream>) -> BTreeMap<String, PortBinding> {
        BTreeMap::from([
            ("iq".into(), PortBinding::Input(input.clone())),
            ("pcm".into(), PortBinding::Output(output.clone())),
        ])
    }

    fn input_block(input: &Stream) -> Arc<StreamBlock> {
        let mut write = input.pool.acquire().unwrap();
        write.bytes_mut().copy_from_slice(&[64, 0, 224, 0]);
        Arc::new(
            input
                .finish(
                    write,
                    SporeBlockInfo {
                        mode: input.pool.mode(),
                        frames: 2,
                        generation: input.generation,
                        position: 9007199254740997,
                        flags: SPORE_HAS_TIME_NS | SPORE_DISCONTINUITY | SPORE_HAS_LOST_FRAMES,
                        center_hz: 0.,
                        time_ns: -7,
                        lost_frames: 4,
                    },
                )
                .map_err(|(_, s)| s)
                .unwrap(),
        )
    }

    async fn receive(ch: &StreamQueue) -> Result<Arc<StreamBlock>> {
        Ok(match ch.recv(ReadId::next()) {
            Operation::Ready(m) => m,
            Operation::Pending(rx) => timeout(LIMIT, rx).await??,
            Operation::Closed => anyhow::bail!("early EOF"),
        })
    }

    async fn waiting(proc: &mut SignalProcessor, event: u32) -> Result<()> {
        timeout(LIMIT, async {
            while proc.get("waiting")? != Value::Integer(event.into()) {
                sleep(Duration::from_millis(1)).await;
            }
            Ok(())
        })
        .await?
    }

    #[tokio::test]
    async fn c_worker_transfers_iq_to_pcm_and_returns_buffers_after_last_reader() -> Result<()> {
        let dir = tempfile::tempdir()?;
        build_c_plugin(dir.path(), "stream.so", "stream.c", false)?;
        let mut runtime = prepare(dir.path(), &processor("rx", "stream.so", "")).await?;
        let proc = runtime.signal_processor("rx").unwrap();
        let (iq, _) = stream(SPORE_FMT_CS8, 0, 1);
        let (pcm, output) = stream(SPORE_FMT_F32, 1, 1);
        let (tap, monitor) = stream(SPORE_FMT_F32, 1, 1);
        assert!(proc.start(bindings(&pcm, &iq)).is_err());
        assert!(proc.start(BTreeMap::new()).is_err());
        let mut ports = bindings(&iq, &pcm);
        ports.insert("tap".into(), PortBinding::Output(tap));
        proc.start(ports)?;
        let pulse = receive(&monitor).await?;
        assert_eq!(pulse.bytes(), 1f32.to_ne_bytes());
        let block = input_block(&iq);
        let retuned = Stream::new(
            Arc::new(Channel::new(Buffer::Block(1))),
            iq.pool.clone(),
            iq.generation + 1,
            Some(456.),
        )?;
        assert_eq!(retuned.try_publish(&block), SPORE_INCOMPATIBLE_FORMAT);
        assert!(block.info().flags & SPORE_HAS_CENTER_HZ != 0);
        assert_eq!(block.info().center_hz, 123.);
        let input_address = block.bytes().as_ptr();
        timeout(LIMIT, async {
            loop {
                match iq.try_publish(&block) {
                    SPORE_OK => break,
                    SPORE_WOULD_BLOCK => tokio::task::yield_now().await,
                    other => panic!("publish status {other}"),
                }
            }
        })
        .await?;
        iq.close();
        assert!(iq.pool.acquire().is_none());
        let message = receive(&output).await?;
        let b = &message;
        let address = b.bytes().as_ptr() as usize;
        assert_eq!(
            proc.get("input_address")?,
            Value::Integer(input_address as isize as i64)
        );
        assert_eq!(
            proc.get("output_address")?,
            Value::Integer(address as isize as i64)
        );
        assert_eq!(b.info().generation, iq.generation);
        assert_eq!(b.info().position, block.info().position);
        assert_eq!(b.info().flags, block.info().flags & !SPORE_HAS_CENTER_HZ);
        assert_eq!((b.info().time_ns, b.info().lost_frames), (-7, 4));
        let a = Arc::new(StreamQueue::new(Buffer::Block(1)));
        let b = Arc::new(StreamQueue::new(Buffer::Block(1)));
        let branches = Fanout::new(vec![a.clone(), b.clone()]).unwrap();
        assert!(branches.try_send(&message).is_ok());
        drop(message);
        drop(a.try_recv()?.unwrap());
        assert!(pcm.pool.acquire().is_none());
        std::thread::spawn(move || {
            let samples = b.try_recv().unwrap().unwrap();
            assert_eq!(address, samples.bytes().as_ptr() as usize);
            assert_eq!(
                samples.bytes(),
                [0.5f32.to_ne_bytes(), (-0.25f32).to_ne_bytes()].concat()
            );
        })
        .join()
        .unwrap();
        assert_eq!(
            pcm.pool.acquire().unwrap().bytes_mut().as_ptr() as usize,
            address
        );
        proc.stop()?;
        drop(block);
        assert_eq!(
            iq.pool.acquire().unwrap().bytes_mut().as_ptr() as *const u8,
            input_address
        );
        Ok(())
    }

    #[tokio::test]
    async fn cancel_each_wait_and_retry_the_same_pending_publish() -> Result<()> {
        let dir = tempfile::tempdir()?;
        build_c_plugin(dir.path(), "stream.so", "stream.c", false)?;
        let mut runtime = prepare(dir.path(), &processor("rx", "stream.so", "")).await?;
        let proc = runtime.signal_processor("rx").unwrap();
        for event in [SPORE_WAIT_READ, SPORE_WAIT_BUFFER, SPORE_WAIT_WRITE] {
            let (iq, _) = stream(SPORE_FMT_CS8, 1, 1);
            let (pcm, output) = stream(SPORE_FMT_F32, 0, 1);
            let held = (event == SPORE_WAIT_BUFFER).then(|| pcm.pool.acquire().unwrap());
            if event != SPORE_WAIT_READ {
                assert_eq!(iq.try_publish(&input_block(&iq)), SPORE_OK);
            }
            proc.start(bindings(&iq, &pcm))?;
            waiting(proc, event).await?;
            proc.stop()?;
            drop(held);
            assert!(iq.pool.acquire().is_some() && pcm.pool.acquire().is_some());
            assert!(matches!(output.try_recv(), Err(channel::WaitError::Closed)));
        }
        let (iq, _) = stream(SPORE_FMT_CS8, 1, 1);
        let (pcm, output) = stream(SPORE_FMT_F32, 1, 1);
        proc.start(bindings(&iq, &pcm))?;
        assert_eq!(iq.try_publish(&input_block(&iq)), SPORE_OK);
        let (_tx, mut stop) = tokio::sync::watch::channel(false);
        assert!(timeout(LIMIT, output.wait_readable(&mut stop)).await?);
        assert!(pcm.pool.acquire().is_none());
        proc.stop()?;
        assert!(
            pcm.pool.acquire().is_some()
                && matches!(output.try_recv(), Err(channel::WaitError::Closed))
        );

        let (iq, _) = stream(SPORE_FMT_CS8, 1, 1);
        let (pcm, output) = stream(SPORE_FMT_F32, 0, 1);
        assert_eq!(iq.try_publish(&input_block(&iq)), SPORE_OK);
        iq.close();
        proc.start(bindings(&iq, &pcm))?;
        waiting(proc, SPORE_WAIT_WRITE).await?;
        let m = receive(&output).await?;
        assert_eq!(m.info().frames, 2);
        proc.stop()?;
        assert!(matches!(output.try_recv(), Err(channel::WaitError::Closed)));
        assert!(pcm.pool.acquire().is_none());
        drop(m);
        assert!(pcm.pool.acquire().is_some());
        Ok(())
    }
    #[tokio::test]
    async fn nfm_tx_flushes_and_resets_at_a_pcm_gap() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let plugin = build_plugin("nfm", Some("nfm_tx"))?;
        let mut runtime =
            prepare(dir.path(), &processor("tx", plugin.to_str().unwrap(), "")).await?;
        let tx = runtime.signal_processor("tx").unwrap();
        let pcm_mode = tx.descriptor().inputs["pcm_in"].modes[0];
        let iq_mode = tx.descriptor().outputs["iq_out"].modes[0];
        let input = Stream::new(
            Arc::new(StreamQueue::new(Buffer::Block(4))),
            BlockPool::new(pcm_mode, 600, 4).unwrap(),
            1,
            None,
        )?;
        let queue = Arc::new(StreamQueue::new(Buffer::Block(0)));
        let output = Stream::new(
            queue.clone(),
            BlockPool::new(iq_mode, 1024, 1).unwrap(),
            2,
            None,
        )?;
        let gap = SPORE_DISCONTINUITY | SPORE_HAS_LOST_FRAMES;
        // Same 600 PCM frames, different block boundaries and 17 missing frames between them.
        for (position, offset, frames, flags) in [
            (0, 0, 503, 0),
            (503, 503, 97, 0),
            (617, 0, 1, gap),
            (618, 1, 599, 0),
        ] {
            let mut write = input.pool.acquire().unwrap();
            for (i, dst) in write.bytes_mut().chunks_exact_mut(4).enumerate() {
                let x = (0.13 * (i + offset) as f32).sin() * 0.1;
                dst.copy_from_slice(&x.to_ne_bytes());
            }
            let info = SporeBlockInfo {
                mode: pcm_mode,
                position,
                frames,
                generation: 1,
                flags,
                lost_frames: if flags == gap { 17 } else { 0 },
                center_hz: 0.,
                time_ns: 0,
            };
            let block = input.finish(write, info).map_err(|(_, s)| s).unwrap();
            assert_eq!(input.try_publish(&Arc::new(block)), SPORE_OK);
        }
        input.close();
        tx.start(BTreeMap::from([
            ("pcm_in".into(), PortBinding::Input(input)),
            ("iq_out".into(), PortBinding::Output(output.clone())),
        ]))?;
        let mut all = Vec::new();
        for start in [0, 617 * 250] {
            let mut received = 0;
            while received < 600 * 250 {
                let block = receive(&queue).await?;
                let info = block.info();
                let after_gap = start != 0 && received == 0;
                assert_eq!(info.generation, 2);
                assert_eq!(info.position, start + received);
                assert_eq!(info.flags, if after_gap { gap } else { 0 });
                assert_eq!(info.lost_frames, if after_gap { 17 * 250 } else { 0 });
                all.extend_from_slice(block.bytes());
                received += info.frames;
            }
            assert_eq!(received, 600 * 250);
        }
        assert_eq!(timeout(LIMIT, output.wait_closed()).await?, SPORE_EOF);
        tx.stop()?;
        let (first, second) = all.split_at(all.len() / 2);
        assert!(first.iter().any(|&v| v != 0));
        assert!(
            first == second,
            "filter, phase or envelope leaked across a gap"
        );
        Ok(())
    }

    #[tokio::test]
    async fn sdk_gain_changes_between_blocks_and_resets_after_stop() -> Result<()> {
        let path = build_plugin("signal-processor-sdk", Some("gain"))?;
        let mut runtime = prepare(
            path.parent().unwrap(),
            &processor("filter", path.file_name().unwrap().to_str().unwrap(), ""),
        )
        .await?;
        let proc = runtime.signal_processor("filter").unwrap();
        let (input, _) = stream(SPORE_FMT_F32, 1, 1);
        let (output, queue) = stream(SPORE_FMT_F32, 1, 1);
        let bind = || {
            BTreeMap::from([
                ("in".into(), PortBinding::Input(input.clone())),
                ("out".into(), PortBinding::Output(output.clone())),
            ])
        };
        proc.start(bind())?;
        for (i, gain) in [1.0, 2.0, -0.5].into_iter().enumerate() {
            proc.set("gain", &Value::Real(gain))?;
            let mut write = input.pool.acquire().unwrap();
            write.bytes_mut()[..4].copy_from_slice(&0.5f32.to_ne_bytes());
            let info = SporeBlockInfo {
                mode: input.pool.mode(),
                frames: 1,
                generation: input.generation,
                position: i as u64,
                flags: 0,
                center_hz: 0.,
                time_ns: 0,
                lost_frames: 0,
            };
            let block = Arc::new(write.finish(info).map_err(|(_, s)| s).unwrap());
            assert_eq!(input.try_publish(&block), SPORE_OK);
            let b = receive(&queue).await?;
            assert_eq!(b.bytes(), (gain as f32 * 0.5).to_ne_bytes());
            assert_eq!(b.info().position, i as u64);
        }
        input.close();
        assert_eq!(timeout(LIMIT, output.wait_closed()).await?, SPORE_EOF);
        proc.stop()?;
        assert_eq!(proc.get("gain")?, Value::Real(1.0));
        Ok(())
    }

    #[tokio::test]
    async fn invalid_input_wakes_the_output_and_reports_the_worker_failure() -> Result<()> {
        let dir = tempfile::tempdir()?;
        build_c_plugin(dir.path(), "stream.so", "stream.c", false)?;
        let mut runtime = prepare(dir.path(), &processor("rx", "stream.so", "")).await?;
        let proc = runtime.signal_processor("rx").unwrap();
        let (iq, input) = stream(SPORE_FMT_CS8, 1, 1);
        let (pcm, _) = stream(SPORE_FMT_F32, 1, 1);
        proc.start(bindings(&iq, &pcm))?;
        let other = Stream::new(
            Arc::new(Channel::new(Buffer::Block(1))),
            iq.pool.clone(),
            iq.generation + 1,
            Some(123.),
        )?;
        input.try_send(input_block(&other)).unwrap();
        assert_eq!(
            timeout(LIMIT, pcm.wait_closed()).await?,
            SPORE_INTERNAL_ERROR
        );
        let reason = format!("{:#}", proc.stop().unwrap_err());
        assert!(
            reason.contains("'rx'") && reason.contains("sample worker status 5"),
            "{reason}"
        );
        Ok(())
    }
}

#[cfg(unix)]
mod graphs {
    use super::*;
    use std::{fs, time::Duration};

    const GRAPH: &str = r#"
[[channel]]
id="input"
capacity=0
[[channel]]
id="pcm"
capacity=1
[[channel]]
id="monitor"
capacity=1
policy="drop"
publish=true
[[channel]]
id="record"
capacity=4
publish=true
[[pipe]]
src="pcm"
dst=["monitor","record"]
[[signal-graph]]
id="receiver"
[signal-graph.ports]
"signal-processor.source.pcm"="input"
"signal-processor.filter.in"="input"
"signal-processor.filter.out"="pcm"
[[module]]
name="main"
entrypoint="main.js"
[[instance]]
id="main"
module="main"
[[instance.scheduler]]
min=1
max=1
[instance.scheduler.restart]
policy="never"
"#;

    async fn graph_config(dir: &Path) -> Result<String> {
        build_c_plugin(dir, "source.so", "generator.c", false)?;
        let gain = build_plugin("signal-processor-sdk", Some("gain"))?;
        Ok(processor("source", "source.so", "")
            + &processor("filter", gain.to_str().unwrap(), "")
            + GRAPH)
    }
    async fn run(dir: &Path, config: &str, script: &str) -> Result<()> {
        fs::write(dir.join("main.js"), script)?;
        let runtime = prepare(dir, config).await?;
        let (_tx, stop) = watch::channel(false);
        tokio::time::timeout(Duration::from_secs(8), runtime.run(stop)).await??;
        Ok(())
    }

    #[tokio::test]
    async fn js_graph_drains_pipes_and_preserves_old_channel_handles_across_restart() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let config = graph_config(dir.path()).await?.replace(
            "id=\"monitor\"\ncapacity=1\npolicy=\"drop\"\npublish=true",
            "id=\"monitor\"\ncapacity=1\npolicy=\"drop\"\npublish=true\n[[channel.metrics]]\ncollect=['buffer','traffic']"
        ) + "\n[system.metrics]\nenabled=true";
        run(dir.path(),&config,r#"
const g=SignalGraph.get("receiver"), src=SignalProcessor.get("source"), filter=SignalProcessor.get("filter");
const check=(v,m)=>{if(!v) throw Error(m)};
const monitor=Channel.get("monitor"), record=Channel.get("record");
check(monitor.tryRecv()===undefined,"before start");
const firstRead=record.recv();
await g.start();
await g.start();
await Promise.all([filter.set("gain",2),filter.set("gain",3)]);
check(await filter.get("gain")===3,"ordered set");
for(const x of [1,2,3]) await src.set("emit",x);
await src.set("finish",true);
const previous=g.wait();
check(await previous==="eof" && await g.wait()==="eof","EOF outcome");
const first= await firstRead;
check(first.position===0n && !first.discontinuity,"before-start read");
await g.start();
check(await filter.get("gain")===1,"fresh instance");
const latest=monitor.tryRecv();
check(latest.generation===first.generation && latest.position===2n && latest.discontinuity && latest.lostFrames===2n,"branch losses");
check(new Float32Array(latest.toUint8Array().buffer)[0]===9,"gain");
check(monitor.type==="signal" && !Reflect.set(monitor,"type","message"),"signal type");
const closed=(e,op)=>e instanceof ChannelClosedError && e instanceof Error &&
    e.name==="ChannelClosedError" && e.channelId==="monitor" && e.channelType==="signal" &&
    e.generation===latest.generation && e.operation===op && e.message.includes("monitor");
check(await monitor.recv().then(()=>false,e=>closed(e,"recv")),"old EOF");
try {monitor.tryRecv();throw Error("expected sync EOF");} catch(e) {check(closed(e,"tryRecv"),"tryRecv EOF");}
check(await monitor.send(latest).then(()=>false,e=>closed(e,"send")),"send EOF");
for(const p of [1n,2n]){let b= await record.recv();check(b.position===p && !b.discontinuity,"record loss");}
check(await record.recv().then(()=>false,e=>e instanceof ChannelClosedError),"record EOF");
const fresh=Channel.get("monitor");check(fresh.tryRecv()===undefined,"new queue");
let waiting=fresh.recv();await src.set("emit",4);
const next= await waiting;
check(next.generation!==latest.generation && next.position===0n,"new generation");
await fresh.send(next);
const envelope=Message.builder().setField("block",next).build();
check(await fresh.send(Message.builder().build()).then(()=>false,e=>e instanceof TypeError),"accepted empty Message");
check(await fresh.send(envelope).then(()=>false,e=>e instanceof TypeError),"accepted Message");
check(await fresh.send(latest).then(()=>false,e=>!(e instanceof ChannelClosedError)),"accepted stale block");
const again=fresh.tryRecv();
check(again.position===next.position && !again.discontinuity && again.lostFrames===undefined,"bad send evicted block");
const stats = await Metric.get("system").gather();
const value = key => stats.find(f => f.name === "spore_channel_" + key)
    .metrics.find(m => m.labels.channel === "monitor").value;
check(value("accepted_total")===5 && value("delivered_total")===3 &&
    value("dropped_total")===2 && value("queue_depth")===0, "generation counters");
waiting=fresh.recv().then(()=>false,e=>!(e instanceof ChannelClosedError) && String(e).includes("cancelled"));
const stopped=g.wait();await g.stop();
check(await stopped==="stopped" && await waiting,"stop wakes readers");
await g.start();const failed=g.wait().then(()=>false,e=>String(e).includes("source fixture failed"));
await src.set("fail",true);check(await failed,"missing failure diagnostic");
"#).await
    }

    #[tokio::test]
    async fn js_wraps_a_signal_block_with_image_and_bytes_without_copying() -> Result<()> {
        use runtime::{Field, Message};
        use std::sync::Arc;
        let dir = tempfile::tempdir()?;
        let config = graph_config(dir.path()).await?
            + r#"
[[channel]]
id="mixed"
capacity=1
publish=true
[[channel]]
id="copy"
capacity=1
[[channel]]
id="other"
capacity=1
[[pipe]]
src="mixed"
dst=["copy","other"]
"#;
        fs::write(
            dir.path().join("main.js"),
            r#"
const graph = SignalGraph.get("receiver"), src = SignalProcessor.get("source");
const out = Channel.get("mixed");
await graph.start();
await src.set("emit",1);
const block = await Channel.get("monitor").recv();
const frame = Image.fromTensor(Tensor.fromShape([1,1,1,3], {dtype:"uint8"}), {layout:"NHWC"});
await out.send(Message.builder().setField("wave",block).setField("frame",frame)
    .setField("tag",Bytes.copyFrom(new Uint8Array([5]))).build());
out.close();
await src.set("finish",true);
await graph.wait();
"#,
        )?;
        let builder = Builder::new(toml::from_str::<ConfigFile>(&config)?.resolve(dir.path())?);
        let record = builder.runtime.stream_reader("record").unwrap();
        let left = builder.runtime.channel("copy").unwrap();
        let right = builder.runtime.channel("other").unwrap();
        let (_tx, stop) = watch::channel(false);
        tokio::time::timeout(Duration::from_secs(8), builder.run(stop)).await??;
        boa_gc::force_collect();
        let a = left.try_recv()?.unwrap();
        let b = right.try_recv()?.unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        let field = |key: &str| &a[&key.encode_utf16().collect::<Vec<_>>()];
        let (Field::Block(block), Field::Image(frame), Field::Bytes(tag)) =
            (field("wave"), field("frame"), field("tag"))
        else {
            panic!("missing fields")
        };
        let original = record.try_recv().unwrap().unwrap();
        assert!(Arc::ptr_eq(block, &original));
        assert_eq!(tag.as_slice(), [5]);
        let refs = (
            Arc::downgrade(block),
            Arc::downgrade(frame),
            Arc::downgrade(tag),
        );
        let queue = channel::Channel::<u8, _>::new(channel::Buffer::DropOldest(1.try_into()?));
        queue.try_send(a).unwrap();
        queue.try_send(Message::default()).unwrap();
        let pending = channel::Channel::new(channel::Buffer::Block(0));
        let channel::Operation::Pending(wait) = pending.send(1, b) else {
            panic!()
        };
        pending.cancel(&1);
        assert_eq!(wait.await, Err(channel::WaitError::Cancelled));
        assert!(refs.1.upgrade().is_none() && refs.2.upgrade().is_none());
        assert_eq!(refs.0.strong_count(), 1);
        drop(original);
        assert!(refs.0.upgrade().is_none());
        Ok(())
    }

    #[tokio::test]
    async fn graph_reports_binding_errors_and_unused_graph_does_not_keep_runtime_alive()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let config = graph_config(dir.path()).await?;
        run(dir.path(), &config, "SignalGraph.get('receiver');").await?;
        for (old, new, expected) in [
            ("filter.out", "filter.other", "unknown port"),
            (
                "filter.in\"=\"input",
                "filter.in\"=\"pcm",
                "reserved for pipe",
            ),
            ("source.pcm", "missing.pcm", "unknown resource"),
            (
                "filter.in\"=\"input",
                "filter.in\"=\"missing",
                "unknown channel",
            ),
        ] {
            let err = prepare(dir.path(), &config.replace(old, new))
                .await
                .err()
                .expect("bad graph accepted");
            let diag = format!("{err:#}");
            assert!(
                diag.contains("receiver") && diag.contains(expected),
                "{diag}"
            );
        }
        let audio = r#"
[[audio-output]]
id="speaker"
device="default"
format="S16"
channels=2
sample_rate='44100Hz'
[[signal-graph]]
id="audio"
[signal-graph.ports]
"signal-processor.source.pcm"="input"
"audio-output.speaker.pcm_in"="input"
"#;
        run(dir.path(),&(config+audio),r#"
let error;try {await SignalGraph.get("audio").start();}catch(e){error=String(e)}
if(!["source.pcm","speaker.pcm_in","F32","S16","44100"].every(x=>error?.includes(x))) throw Error(error);
"#).await
    }
    #[tokio::test]
    async fn two_graphs_attach_and_detach_consumers_of_one_source() -> Result<()> {
        let dir = tempfile::tempdir()?;
        build_c_plugin(dir.path(), "source.so", "generator.c", false)?;
        let gain = build_plugin("signal-processor-sdk", Some("gain"))?;
        let mut config = processor("source", "source.so", "")
            + &processor("extra", "source.so", "")
            + &processor("left", gain.to_str().unwrap(), "")
            + &processor("right", gain.to_str().unwrap(), "");
        config += r#"
[[channel]]
id="samples"
capacity=0
[[channel]]
id="extra_out"
capacity=1
[[pipe]]
src="samples"
dst=["left_in","right_in"]
[[module]]
name="main"
entrypoint="main.js"
[[instance]]
id="main"
module="main"
[[instance.scheduler]]
min=1
max=1
[instance.scheduler.restart]
policy="on_failure"
delay='1ms'
max_retries=1
[[channel]]
id="attempt"
capacity=1
publish=true
"#;
        for side in ["left", "right"] {
            config += &format!(
                r#"
[[channel]]
id="{side}_in"
capacity=0
[[channel]]
id="{side}_out"
capacity=1
publish=true
[[signal-graph]]
id="{side}"
[signal-graph.ports]
"signal-processor.source.pcm"="samples"
"signal-processor.{side}.in"="{side}_in"
"signal-processor.{side}.out"="{side}_out"
"#
            );
            if side == "right" {
                config += "'signal-processor.extra.pcm'='extra_out'\n";
            }
        }
        run(dir.path(),&config,r#"
const attempt=Channel.get("attempt");
if (attempt.tryRecv() !== undefined) throw Error("unexpected restart");
await attempt.send(Message.builder().build());
const a=SignalGraph.get("left"),b=SignalGraph.get("right"),src=SignalProcessor.get("source");
const extra=SignalProcessor.get("extra");
const left=Channel.get("left_out"),right=Channel.get("right_out");
const next=async(ch,p)=>{if((await ch.recv()).position!==BigInt(p))throw Error("lost source position "+p);};
await a.start();
if (left.canClose || right.canClose) throw Error("observer can close");
try { left.close(); throw Error("unexpected close"); }
catch(e) { if (!(e instanceof TypeError) || !e.message.includes("left_out")) throw e; }
await extra.set("reject_start",true);
const failure=await b.start().then(()=>"",e=>String(e));
if(!failure.includes("fixture start rejected"))throw Error(failure);
await src.set("emit",1);await next(left,0);
await b.start();await src.set("emit",2);await next(left,1);await next(right,1);
await a.stop();await src.set("emit",3);await next(right,2);
await a.start();await src.set("emit",4);await next(Channel.get("left_out"),3);await next(right,3);
await extra.set("finish",true);
await src.set("finish",true);
if(await a.wait()!=="eof" || await b.wait()!=="eof")throw Error("shared EOF");
try {await right.recv();throw Error("data after EOF");}
catch(e) {if (!(e instanceof ChannelClosedError)) throw e;}
"#).await
    }

    #[tokio::test]
    async fn graph_recovers_after_a_native_handle_stops_its_source() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let config = graph_config(dir.path()).await?;
        fs::write(
            dir.path().join("main.js"),
            r#"
const graph = SignalGraph.get("receiver"), src = SignalProcessor.get("source");
await graph.start();
await src.set("emit", 1);
const failure = await graph.wait().then(() => "", e => String(e));
if (!failure.includes("signal-processor 'source'")) throw Error("missing source: " + failure);
await graph.start();
await src.set("finish", true);
if (await graph.wait() !== "eof") throw Error("restart failed");
"#,
        )?;
        let builder = Builder::new(toml::from_str::<ConfigFile>(&config)?.resolve(dir.path())?);
        let record = builder.runtime.stream_reader("record").unwrap();
        let (_tx, stop) = watch::channel(false);
        let mut prepared = builder.prepare(stop.clone()).await?;
        let mut source = prepared.signal_processor("source").unwrap().clone();
        let interrupt = async {
            assert_eq!(record.recv().await.unwrap().info().position, 0);
            tokio::task::spawn_blocking(move || source.stop())
                .await?
                .map_err(anyhow::Error::from)
        };
        tokio::time::timeout(Duration::from_secs(8), async {
            tokio::try_join!(
                async { prepared.run(stop).await.map_err(anyhow::Error::from) },
                interrupt
            )
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn stop_cancels_blocked_control_call_and_all_pending_observers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        build_c_plugin(dir.path(), "source.so", "generator.c", false)?;
        let config = processor("source", "source.so", "")
            + r#"
[[channel]]
id="direct"
capacity=0
publish=true
[[signal-graph]]
id="g"
[signal-graph.ports]
"signal-processor.source.pcm"="direct"
[[module]]
name="main"
entrypoint="main.js"
[[instance]]
id="main"
module="main"
[[instance.scheduler]]
min=1
max=1
[instance.scheduler.restart]
policy="never"
"#;
        run(dir.path(),&config,r#"
const g=SignalGraph.get("g"), source=SignalProcessor.get("source");
await g.start();
const rejected=p=>p.then(()=>false,()=>true);
const writes=[rejected(source.set("emit",1)),rejected(source.set("emit",2))];
await g.stop();
if(!(await Promise.all(writes)).every(Boolean))throw Error("pending set was applied");
await g.start();
const ch=Channel.get("direct"), reads=[ch.recv(),ch.recv(),ch.recv()].map(p=>p.then(()=>false,e=>e instanceof ChannelClosedError));
await source.set("finish",true);
if(!(await Promise.all(reads)).every(Boolean)||await g.wait()!=="eof")throw Error("missing EOF");
"#).await
    }

    async fn graph_with_sinks(dir: &Path, ids: &[&str]) -> Result<String> {
        let mut config = graph_config(dir).await?;
        build_c_plugin(dir, "sink.so", "sink.c", false)?;
        for (capacity, id) in ids.iter().enumerate() {
            let port = format!(r#""signal-processor.{id}.pcm"="{id}-in""#);
            config = config
                .replace("dst=[", &format!(r#"dst=["{id}-in","#))
                .replace(
                    "[signal-graph.ports]",
                    &format!("[signal-graph.ports]\n{port}"),
                );
            config += &processor(id, "sink.so", "");
            config += &format!("\n[[channel]]\nid='{id}-in'\ncapacity={capacity}\n");
        }
        Ok(config)
    }

    #[tokio::test]
    async fn wait_reports_each_detached_sink_and_the_final_source_failure() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let config = graph_with_sinks(dir.path(), &["sink", "second"]).await?;
        run(
            dir.path(),
            &config,
            r#"
const graph = SignalGraph.get("receiver");
const source = SignalProcessor.get("source");
const outcome = () => graph.wait().then(() => "", e => String(e));
await graph.start();
const early = outcome();
const reader = Channel.get("record");
// The first sink blocks immediately. The second blocks only after accepting one block.
for (const [position, id] of ["sink","second"].entries()) {
    await source.set("emit", position + 1);
    await SignalProcessor.get(id).set("fail", true);
    if ((await reader.recv()).position !== BigInt(position)) throw Error("missing block");
}
const pending = reader.recv().then(() => false, e => !(e instanceof ChannelClosedError));
await source.set("fail", true);
if (!await pending) throw Error("source failure became EOF");
const message = await early;
for (const id of ["sink","second","source"]) {
    if (message.split("signal-processor '" + id + "'").length !== 2) throw Error(message);
}
if (message.split("sink disconnected").length !== 3 || !message.includes("source fixture failed"))
    throw Error(message);
if (await outcome() !== message) throw Error("late wait lost diagnostics");
await graph.start();
const next = graph.wait();
await graph.stop();
if (await next !== "stopped") throw Error("previous failure leaked into restart");
"#,
        )
        .await
    }

    #[tokio::test]
    async fn failed_sink_releases_a_blocked_fanout_while_healthy_branch_keeps_running() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let mut config = graph_with_sinks(dir.path(), &["sink"]).await?;
        let observe = r#"
const graph = SignalGraph.get("receiver");
const source = SignalProcessor.get("source");
const sink = SignalProcessor.get("sink");
await graph.start();
const reader = Channel.get("record");
const outcome = graph.wait().then(() => false, err => String(err).includes("sink disconnected"));

await source.set("emit", 1);
await sink.set("fail", true);
if ((await reader.recv()).position !== 0n) throw Error("blocked branch");
await source.set("emit", 2);
if ((await reader.recv()).position !== 1n) throw Error("source stopped");
await source.set("finish", true);
if (await reader.recv().then(() => true, e => !(e instanceof ChannelClosedError)) || !await outcome) throw Error("lost branch outcome");
"#;
        run(dir.path(), &config, observe).await?;

        let gain = build_plugin("signal-processor-sdk", Some("gain"))?;
        config += &processor("speaker", gain.to_str().unwrap(), "");
        config += "\n[[channel]]\nid='speaker-out'\ncapacity=1\npolicy='drop'\npublish=true\n";
        config = config.replace(
            r#""signal-processor.sink.pcm"="sink-in""#,
            r#""signal-processor.sink.pcm"="sink-in"
"signal-processor.speaker.in"="record"
"signal-processor.speaker.out"="speaker-out""#,
        );
        run(
            dir.path(),
            &config,
            &observe.replace("record", "speaker-out"),
        )
        .await
    }

    #[tokio::test]
    async fn graph_outlives_starting_js_instance_until_terminal_sink_finishes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        build_c_plugin(dir.path(), "source.so", "generator.c", false)?;
        build_c_plugin(dir.path(), "sink.so", "sink.c", false)?;
        let config = processor("source", "source.so", "")
            + &processor("sink", "sink.so", "")
            + r#"
[[channel]]
id="samples"
capacity=1
[[channel]]
id="ready"
capacity=1
publish=true
[[signal-graph]]
id="test"
[signal-graph.ports]
"signal-processor.source.pcm"="samples"
"signal-processor.sink.pcm"="samples"
[[module]]
name="main"
entrypoint="main.js"
[[instance]]
id="main"
module="main"
[[instance.scheduler]]
min=1
max=1
[instance.scheduler.restart]
policy="never"
"#;
        fs::write(
            dir.path().join("main.js"),
            "await SignalGraph.get('test').start(); const src=SignalProcessor.get('source'); await src.set('emit',1);await src.set('finish',true);await Channel.get('ready').send(Message.builder().build());",
        )?;
        let builder = Builder::new(toml::from_str::<ConfigFile>(&config)?.resolve(dir.path())?);
        let ready = builder.runtime.channel("ready").unwrap();
        let (_tx, stop) = watch::channel(false);
        let mut prepared = builder.prepare(stop.clone()).await?;
        let mut sink = prepared.signal_processor("sink").unwrap().clone();
        let run = prepared.run(stop);
        tokio::pin!(run);
        let handoff = async {
            if let channel::Operation::Pending(rx) =
                ready.recv(runtime::instance::InstanceId::next())
            {
                rx.await?;
            }
            Ok::<(), anyhow::Error>(())
        };
        tokio::select! {r=&mut run=>anyhow::bail!("runtime exited before sink drained: {r:?}"),r=handoff=>r?,}
        assert!(
            tokio::time::timeout(Duration::from_millis(30), &mut run)
                .await
                .is_err()
        );
        tokio::task::spawn_blocking(move || sink.set("drain", &Value::Bool(true))).await??;
        tokio::time::timeout(Duration::from_secs(3), run).await??;
        Ok(())
    }
    #[tokio::test]
    async fn failed_start_rolls_back_consumers_and_preserves_a_prestart_reader() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let config = graph_config(dir.path()).await?;
        run(dir.path(),&config,r#"
const g=SignalGraph.get("receiver"), src=SignalProcessor.get("source"), filter=SignalProcessor.get("filter");
const first=Channel.get("monitor").recv();
await filter.set("gain",7);
await src.set("reject_start",true);
const err=await g.start().then(()=>"",e=>String(e));
if(!err.includes("fixture start rejected") || err.split("signal-processor 'source'").length !== 2)
    throw Error("unexpected diagnostic: "+err);
if(await g.wait().then(()=>true,()=>false))throw Error("failed start has a result");
await g.start();if(await filter.get("gain")!==1)throw Error("consumer from failed attempt remained");
await src.set("emit",1);await src.set("finish",true);
if((await first).frames!==1n || await g.wait()!=="eof")throw Error("retry failed");
"#).await
    }
}

async fn run_js(dir: &Path, config: &str, script: &str) -> Result<()> {
    std::fs::write(dir.join("receiver.js"), script)?;
    let runtime = prepare(dir, config).await?;
    let (_tx, stop) = watch::channel(false);
    tokio::time::timeout(std::time::Duration::from_secs(8), runtime.run(stop))
        .await?
        .map_err(anyhow::Error::from)
}

#[cfg(target_os = "linux")]
#[path = "signal_processor/audio.rs"]
mod audio;

#[path = "signal_processor/nfm.rs"]
mod nfm;

#[cfg(target_os = "linux")]
#[path = "signal_processor/soapy.rs"]
mod soapy;
