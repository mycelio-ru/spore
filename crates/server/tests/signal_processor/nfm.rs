use super::*;
use runtime::Fields;
use signal_processor_abi::*;
use std::{sync::Arc, time::Duration};

const EXAMPLE: &str = include_str!("../../../../examples/project/nfm/config.toml");
const CONTROL: &str = r#"
const graph = SignalGraph.get("receiver");
const nfm = SignalProcessor.get("nfm");
const gate = Channel.get("gate");
await graph.start();
let frames = 0n;
while (frames < 19200n) {
    const b = await gate.recv();
    if (b.centerHz !== 433500000 || b.position !== frames) throw Error("wrong capture metadata");
    if (frames === 0n && !await Channel.get("pcm").send(b).then(() => false,
        e => String(e).includes("incompatible"))) throw Error("PCM accepted IQ");
    frames += b.frames;
}
if (frames !== 19200n) throw Error("fixture gate must stop exactly between weak sections");
await Channel.get("consumed").recv();
if (await nfm.get("freq_hz") !== 433512500n) throw Error("wrong station");
if (await nfm.set("freq_hz", 500000000n).then(() => true, () => false)) throw Error("out-of-band retune");
if (await nfm.set("squelch_db", 1).then(() => true, () => false)) throw Error("threshold above full scale");
if (await nfm.get("squelch_db") !== -18) throw Error("unexpected default squelch");
await nfm.set("squelch_db", -36);
if (await nfm.get("squelch_db") !== -36) throw Error("threshold not applied");
try { while (true) await gate.recv(); } catch (e) { if (!(e instanceof ChannelClosedError)) throw e; }
if (await graph.wait() !== "eof") throw Error("recording did not finish");
"#;

fn config(plugin: &Path) -> String {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../nfm/fixtures/tone.sigmf-meta");
    EXAMPLE
        .replace(
            "../../../crates/nfm/fixtures/tone.sigmf-meta",
            fixture.to_str().unwrap(),
        )
        .replace("../../../target/debug/libnfm.so", plugin.to_str().unwrap())
}

async fn replay(plugin: &Path, chunk: usize) -> Result<Vec<f32>> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("receiver.js"), CONTROL)?;
    let config = config(plugin)
        .replace(
            "[signal-graph.ports]",
            "[signal-graph.ports]\n\"signal-processor.nfm.carrier_out\" = \"carrier\"",
        )
        .replace(
            "[signal-device.options]",
            &format!("[signal-device.options]\nblock_frames = {chunk}"),
        )
        .replace(
            r#""signal-processor.nfm.iq_in" = "iq""#,
            r#""signal-processor.nfm.iq_in" = "input""#,
        )
        + r#"
[[channel]]
id = "carrier"
capacity = 1
publish = true
[[channel]]
id = "gate"
capacity = 0
publish = true
[[channel]]
id = "input"
capacity = 0
[[pipe]]
src = "iq"
dst = ["gate", "input"]
[[channel]]
id = "consumed"
capacity = 1
publish = true
"#;
    let builder = Builder::new(toml::from_str::<ConfigFile>(&config)?.resolve(dir.path())?);
    let reader = builder.runtime.stream_reader("pcm").unwrap();
    let carrier = builder.runtime.stream_reader("carrier").unwrap();
    let consumed = builder.runtime.channel("consumed").unwrap();
    let (_stop, stop) = watch::channel(false);
    let collect = async {
        let mut audio = Vec::new();
        loop {
            let block = match reader.recv().await {
                Ok(msg) => msg,
                Err(SPORE_EOF) => break,
                Err(status) => anyhow::bail!("unexpected PCM status {status}"),
            };
            let info = block.info();
            anyhow::ensure!(
                info.mode.format == SPORE_FMT_F32
                    && info.mode.channels == 1
                    && info.mode.sample_rate_hz == 48_000.
                    && info.flags == 0,
                "wrong PCM mode or flags"
            );
            anyhow::ensure!(
                info.position == audio.len() as u64 && info.frames > 0,
                "PCM gap"
            );
            let (samples, _) = block.bytes().as_chunks::<4>();
            let mask = carrier
                .recv()
                .await
                .map_err(|s| anyhow::anyhow!("carrier status {s}"))?;
            let header = mask.info();
            assert_eq!(header.generation, info.generation);
            assert_eq!(header.position, info.position);
            assert_eq!(header.frames, info.frames);
            for (i, &v) in mask.bytes().as_chunks::<4>().0.iter().enumerate() {
                let open = f32::from_ne_bytes(v);
                match audio.len() + i {
                    240..2400 | 5040..7200 => assert_eq!(open, 1.),
                    2640..4800 => assert_eq!(open, 0.),
                    _ => assert!(open == 0. || open == 1.),
                }
            }
            audio.extend(samples.iter().copied().map(f32::from_ne_bytes));
            if audio.len() == 4800 {
                anyhow::ensure!(
                    consumed.try_send(Arc::new(Fields::new())).is_ok(),
                    "duplicate gate acknowledgement"
                );
            }
        }
        assert_eq!(carrier.recv().await.unwrap_err(), SPORE_EOF);
        Ok(audio)
    };
    let (_, audio) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::try_join!(
            async { builder.run(stop).await.map_err(anyhow::Error::from) },
            collect
        )
    })
    .await??;
    Ok(audio)
}

fn check_tone(audio: &[f32]) {
    let crossings: Vec<_> = audio
        .windows(2)
        .enumerate()
        .filter(|(_, s)| s[0] <= 0. && s[1] > 0.)
        .map(|(i, s)| i as f32 - s[0] / (s[1] - s[0]))
        .collect();
    assert!(crossings.len() > 25, "missing 1 kHz tone");
    let hz = 48000. * (crossings.len() - 1) as f32 / (crossings.last().unwrap() - crossings[0]);
    assert!((hz - 1000.).abs() < 5., "tone {hz} Hz");
    let rms = (audio.iter().map(|s| s * s).sum::<f32>() / audio.len() as f32).sqrt();
    assert!((0.66..0.75).contains(&rms), "tone RMS {rms}");
}

fn loopback(dir: &Path) -> Result<String> {
    let mut config = include_str!("../../../../examples/project/hackrf-tx/loopback.toml")
        .replace("input.f32", dir.join("input.f32").to_str().unwrap())
        .replace(
            "loopback.sigmf-data",
            dir.join("loopback.sigmf-data").to_str().unwrap(),
        );
    for example in [None, Some("pcm_file"), Some("nfm_tx"), Some("iq_recorder")] {
        let plugin = build_plugin("nfm", example)?;
        config = config.replace(
            &format!("lib{}.so", example.unwrap_or("nfm")),
            plugin.to_str().unwrap(),
        );
    }
    Ok(config)
}

#[tokio::test]
async fn nfm_tx_records_baseband_while_rx_recovers_the_tone() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = loopback(dir.path())?;
    let input = dir.path().join("input.f32");
    let recording = dir.path().join("loopback.sigmf-data");
    // Cross a 4096-frame input boundary and leave a tail shorter than the fade.
    let frames = 4193;
    let tone: Vec<u8> = (0..frames)
        .flat_map(|i| (0.075 * (std::f32::consts::TAU * i as f32 / 48.).sin()).to_ne_bytes())
        .collect();
    std::fs::write(&input, &tone)?;
    std::fs::write(dir.path().join("voice.f32"), &tone)?;
    let receiver = include_str!("../../../../examples/project/hackrf-tx/receiver.js");
    run_js(dir.path(), &config, receiver).await?;
    let bytes = std::fs::read(&recording)?;
    assert_eq!(bytes.len(), frames * 250 * 2);
    assert_eq!(&bytes[..2], &[0, 0]);
    assert_eq!(&bytes[bytes.len() - 2..], &[0, 0]);
    let error = run_js(dir.path(), &config, receiver).await.unwrap_err();
    assert!(format!("{error:#}").contains("recorder"), "{error:#}");
    assert_eq!(std::fs::read(recording)?, bytes);
    Ok(())
}

#[tokio::test]
async fn nfm_tx_handles_empty_input_and_rejects_bad_pcm_or_unreferenced_tuning() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = loopback(dir.path())?;
    let input = dir.path().join("input.f32");
    let script = r#"
const g = SignalGraph.get("receiver");
await g.start();
if (await g.wait() !== "eof") throw Error("missing EOF");
"#;
    std::fs::write(&input, [])?;
    run_js(dir.path(), &config, script).await?;
    assert_eq!(
        std::fs::metadata(dir.path().join("loopback.sigmf-data"))?.len(),
        0
    );
    for (id, data) in [
        ("file", vec![0]),
        ("tx", f32::NAN.to_ne_bytes().to_vec()),
        ("nfm", 0.1_f32.to_ne_bytes().to_vec()),
    ] {
        std::fs::write(&input, data)?;
        let config = config
            .replace("loopback.sigmf-data", &format!("{id}.sigmf-data"))
            .replace("freq = \"0Hz\"", "freq = \"1Hz\"");
        let error = run_js(dir.path(), &config, script).await.unwrap_err();
        assert!(
            format!("{error:#}").contains(&format!("signal-processor '{id}'")),
            "{error:#}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn sigmf_recording_through_nfm_is_invariant_to_blocks_and_applies_js_squelch() -> Result<()> {
    check_receiver(&build_plugin("nfm", None)?, 0.).await
}

#[tokio::test]
#[ignore = "requires GNU Radio 3.10 development libraries"]
async fn gnuradio_uses_the_same_abi_ports_and_controls() -> Result<()> {
    let plugin = build_plugin_with("nfm", Some("nfm_gnuradio"), &["--features", "gnuradio"])?;
    // GNU Radio's vectorized DSP can round differently at scheduler block boundaries.
    check_receiver(&plugin, 1e-5).await?;
    check_restart(&plugin).await?;
    check_rejected_recordings(&plugin, "12000000").await
}

fn check_recording(pcm: &[f32]) {
    assert_eq!(pcm.len(), 7200);
    check_tone(&pcm[240..2400]);
    assert!(pcm[2640..4800].iter().all(|&v| v == 0.), "squelch leaked");
    check_tone(&pcm[5040..7200]);
}

async fn check_receiver(plugin: &Path, tolerance: f32) -> Result<()> {
    let pcm = replay(plugin, 240).await?;
    // 75 is not divisible by the decimation factor. Partial groups must cross ABI blocks.
    let other = replay(plugin, 75).await?;
    check_recording(&pcm);
    check_recording(&other);
    for (i, (a, b)) in pcm.iter().zip(other).enumerate() {
        assert!((a - b).abs() <= tolerance, "frame {i}: {a} versus {b}");
    }
    Ok(())
}

#[tokio::test]
async fn sigmf_restart_preserves_last_observer_block_and_stops_a_blocked_file_source() -> Result<()>
{
    check_restart(&build_plugin("nfm", None)?).await
}

async fn check_restart(plugin: &Path) -> Result<()> {
    let dir = tempfile::tempdir()?;
    // Backend and DSP IDs live in independent namespaces.
    let config = config(plugin)
        .replace("recording", "nfm")
        .replace("zero_code =", "block_frames = 75\nzero_code =")
        .replace(
            r#""signal-processor.nfm.audio_out" = "pcm""#,
            r#""signal-processor.nfm.audio_out" = "out""#,
        )
        + r#"
[[channel]]
id = "out"
capacity = 1
[[channel]]
id = "monitor"
capacity = 1
policy = "drop"
publish = true
[[pipe]]
src = "out"
dst = ["pcm", "monitor"]
[[channel]]
id = "begin"
capacity = 1
publish = true
[[channel]]
id = "started"
capacity = 1
publish = true
[[module]]
name = "start"
entrypoint = "start.js"
[[instance]]
id = "start"
module = "start"
"#;
    std::fs::write(
        dir.path().join("start.js"),
        r#"
await Channel.get("begin").recv();
await SignalGraph.get("receiver").start();
await Channel.get("started").send(Message.builder().build());
"#,
    )?;
    run_js(dir.path(), &config, r#"
const graph = SignalGraph.get("receiver");
const original = Channel.get("monitor");
const pcm = Channel.get("pcm");
await Channel.get("begin").send(Message.builder().build());
await Channel.get("started").recv();
try { while (true) await pcm.recv(); } catch (e) { if (!(e instanceof ChannelClosedError)) throw e; }
if (await graph.wait() !== "eof") throw Error("first EOF");

await graph.start();
const last = await original.recv();
if (last.position + last.frames !== 7200n || !last.discontinuity || await original.recv().then(() => true, e => !(e instanceof ChannelClosedError))) {
    throw Error("lost previous generation");
}
const oldBytes = last.toUint8Array();
const second = Channel.get("pcm");
let position = 0n;
while (true) {
    let block;
    try { block = await second.recv(); }
    catch (e) { if (e instanceof ChannelClosedError) break; throw e; }
    if (block.generation === last.generation || block.position !== position) throw Error("bad restart");
    position += block.frames;
}
if (position !== 7200n || await graph.wait() !== "eof") throw Error("second EOF");
if (!last.toUint8Array().every((x, i) => x === oldBytes[i])) throw Error("retained block changed");

await graph.start();
const stopped = graph.wait();
await graph.stop();
if (await stopped !== "stopped") throw Error("file replay ignored stop");
"#).await
}

const TONE_IQ: &[u8] = include_bytes!("../../../nfm/fixtures/tone.sigmf-data");

fn raw_replay(dir: &Path, data: &[u8]) -> Result<Builder> {
    std::fs::write(dir.join("input.sigmf-data"), data)?;
    std::fs::write(
        dir.join("input.sigmf-meta"),
        include_str!("../../../nfm/fixtures/tone.sigmf-meta"),
    )?;
    std::fs::write(
        dir.join("receiver.js"),
        r#"
const graph = SignalGraph.get("replay");
await graph.start();
await graph.wait();
"#,
    )?;
    let config = r#"
[[signal-device]]
id="file"
backend="sigmf"
[signal-device.options]
path="input.sigmf-meta"
block_frames=257
[[channel]]
id="iq"
capacity=0
[[signal-graph]]
id="replay"
[signal-graph.ports]
"signal-device.file.iq_out"="iq"
[[module]]
name="receiver"
entrypoint="receiver.js"
[[instance]]
id="receiver"
module="receiver"
[[instance.scheduler]]
min=1
max=1
[instance.scheduler.restart]
policy="never"
"#;
    Ok(Builder::new(
        toml::from_str::<ConfigFile>(config)?.resolve(dir)?,
    ))
}

#[tokio::test]
async fn sigmf_delivers_a_short_final_block_before_eof_and_accepts_empty_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for data in [TONE_IQ, &[]] {
        let rt = raw_replay(dir.path(), data)?;
        let iq = rt.runtime.stream_reader("iq").unwrap();
        let (_tx, stop) = watch::channel(false);
        let verify = async {
            for (index, expected) in data.chunks(257 * 2).enumerate() {
                let block = iq.recv().await.unwrap();
                assert_eq!(block.info().position, index as u64 * 257);
                assert_eq!(block.bytes(), expected);
            }
            assert_eq!(iq.recv().await.unwrap_err(), SPORE_EOF);
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(rt.run(stop), verify)
        })
        .await?;
        result?;
    }
    Ok(())
}

#[tokio::test]
async fn sigmf_shutdown_does_not_wait_for_retained_blocks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let rt = raw_replay(dir.path(), TONE_IQ)?;
    let iq = rt.runtime.stream_reader("iq").unwrap();
    let (tx, stop) = watch::channel(false);
    let hold = async {
        // A single unbuffered branch has four blocks in its pool.
        let mut blocks = Vec::new();
        for _ in 0..4 {
            blocks.push(iq.recv().await.unwrap());
        }
        tx.send_replace(true);
        blocks
    };
    let (result, blocks) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(rt.run(stop), hold)
    })
    .await?;
    result?;
    assert_eq!(iq.try_recv().unwrap_err(), SPORE_CANCELLED);
    for (block, expected) in blocks.iter().zip(TONE_IQ.chunks(257 * 2)) {
        assert_eq!(block.bytes(), expected);
    }
    Ok(())
}

#[tokio::test]
async fn sigmf_truncation_during_replay_fails_the_graph_and_wakes_the_reader() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let rt = raw_replay(dir.path(), TONE_IQ)?;
    let iq = rt.runtime.stream_reader("iq").unwrap();
    let (_tx, stop) = watch::channel(false);
    let truncate = async {
        assert_eq!(iq.recv().await.unwrap().info().position, 0);
        std::fs::write(dir.path().join("input.sigmf-data"), [])?;
        // The unbuffered channel permits at most one more block already read from disk.
        let status = match iq.recv().await {
            Ok(_) => iq.recv().await.unwrap_err(),
            Err(status) => status,
        };
        assert_eq!(status, SPORE_INTERNAL_ERROR);
        Ok::<_, std::io::Error>(())
    };
    let (result, check) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(rt.run(stop), truncate)
    })
    .await?;
    check?;
    let error = format!("{:#}", result.unwrap_err());
    assert!(
        error.contains("input.sigmf-data") && error.contains("replay"),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn sigmf_refuses_incompatible_modes_and_truncated_pairs_before_capture() -> Result<()> {
    check_rejected_recordings(&build_plugin("nfm", None)?, "192001").await
}

async fn check_rejected_recordings(plugin: &Path, unsupported_rate: &str) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = config(plugin);
    let absolute = Path::new(env!("CARGO_MANIFEST_DIR")).join("../nfm/fixtures/tone.sigmf-meta");
    let config = config.replace(absolute.to_str().unwrap(), "input.sigmf-meta");
    let meta = include_str!("../../../nfm/fixtures/tone.sigmf-meta");
    std::fs::write(dir.path().join("input.sigmf-data"), [0u8])?;
    let uncalibrated = config.replace("zero_code = 0.0\nfull_scale = 128.0", "");
    for (config, metadata, expected) in [
        (&config, meta.replace("ci8", "cu8"), "CU8"),
        (
            &config,
            meta.replace("192000", unsupported_rate),
            unsupported_rate,
        ),
        (
            &uncalibrated,
            meta.into(),
            "incompatible SigMF capture mode",
        ),
        (&config, meta.into(), "complete I/Q pairs"),
    ] {
        std::fs::write(dir.path().join("input.sigmf-meta"), metadata)?;
        let error = run_js(
            dir.path(),
            config,
            "await SignalGraph.get('receiver').start();",
        )
        .await
        .unwrap_err();
        let err = format!("{error:#}");
        assert!(err.contains(expected) && err.contains("recording"), "{err}");
        if expected != "complete I/Q pairs" {
            assert!(
                err.contains("signal-processor.nfm.iq_in") && err.contains("CS8"),
                "{err}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn exiting_js_releases_its_retained_samples_so_the_file_can_drain() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = config(&build_plugin("nfm", None)?)
        .replace("zero_code =", "block_frames = 75\nzero_code =")
        .replace(
            "policy = \"block\"\npublish = true",
            "policy = \"drop\"\npublish = true",
        );
    std::fs::write(
        dir.path().join("receiver.js"),
        r#"
const monitor = Channel.get("pcm");
await SignalGraph.get("receiver").start();
globalThis.retained = [];
// These five distinct frames fill this output's pool. The graph outlives this context.
for (let i = 0; i < 5; i++) retained.push(await monitor.recv());
"#,
    )?;
    let rt = Builder::new(toml::from_str::<ConfigFile>(&config)?.resolve(dir.path())?);
    let monitor = rt.runtime.stream_reader("pcm").unwrap();
    let (_tx, stop) = watch::channel(false);
    tokio::time::timeout(Duration::from_secs(8), rt.run(stop)).await??;
    let block = monitor.try_recv().unwrap().expect("last PCM block");
    assert_eq!(block.info().position + block.info().frames, 7200);
    assert!(matches!(monitor.try_recv(), Err(SPORE_EOF)));
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn alsa_output_drains_sigmf_and_reports_a_missing_device_before_start() -> Result<()> {
    if unsafe { libloading::Library::new("libasound.so.2") }.is_err() {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let config = config(&build_plugin("nfm", None)?).replace(
        "[[module]]",
        r#"
"audio-output.speaker.pcm_in" = "pcm"
[[audio-output]]
id = "speaker"
device = "null"
format = "F32"
channels = 1
sample_rate = '48kHz'
[[module]]"#,
    );
    run_js(
        dir.path(),
        &config,
        r#"
const graph = SignalGraph.get("receiver");
await graph.start();
if (await graph.wait() !== "eof") throw Error("missing ALSA drain");
await graph.start();
await graph.stop();
"#,
    )
    .await?;
    let bad = config.replace("device = \"null\"", "device = \"spore-absent-pcm\"");
    let error = run_js(
        dir.path(),
        &bad,
        "await SignalGraph.get('receiver').start()",
    )
    .await
    .unwrap_err();
    let message = format!("{error:#}");
    assert!(
        message.contains("speaker") && message.contains("spore-absent-pcm"),
        "{message}"
    );
    Ok(())
}

#[tokio::test]
async fn device_tuning_is_explicit_and_never_opens_hardware_at_load() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let plugin = build_plugin("nfm", None)?;
    let config = config(&plugin);
    let live = config.replace("backend = \"sigmf\"", "backend = \"soapy\"");
    run_js(dir.path(), &live, r#"
const rx = SignalDevice.get("recording");
const graph = SignalGraph.get("receiver");
const error = await graph.start().then(() => "", e => String(e));
if (!error.includes("setCenterFrequency")) throw Error(error);
for (const value of [-1, NaN, Infinity]) {
    if (await rx.setCenterFrequency(value).then(() => true, () => false)) throw Error("invalid center");
}
await rx.setCenterFrequency(433500000);
"#).await?;
    run_js(dir.path(), &config, r#"
const recording = SignalDevice.get("recording");
if (await recording.setCenterFrequency(1).then(() => true, () => false)) throw Error("changed recording center");
"#).await
}

#[tokio::test]
async fn incompatible_speaker_rejects_live_graph_before_opening_rx() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let plugin = build_plugin("nfm", None)?;
    let config = include_str!("../../../../examples/project/hackrf/config.toml")
        .replace(
            "../../../target/release/libnfm.so",
            plugin.to_str().unwrap(),
        )
        .replace("device = \"default\"", "format = \"S16\"");
    let error = run_js(
        dir.path(),
        &config,
        "await SignalGraph.get('receiver').start()",
    )
    .await
    .unwrap_err();
    let message = format!("{error:#}");
    for expected in [
        "audio-output.speaker.pcm_in",
        "signal-processor.nfm_rx.audio_out",
        "S16",
        "F32",
    ] {
        assert!(message.contains(expected), "{message}");
    }
    Ok(())
}

#[tokio::test]
async fn level_meter_integrates_pcm_across_blocks_and_discards_partial_window() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let level = build_plugin("signal-processor-sdk", Some("level"))?;
    let config = config(&build_plugin("nfm", None)?).replace(
        "[[module]]",
        &format!(
            r#"
"signal-processor.level.pcm_in" = "pcm"
"signal-processor.level.rms_out" = "levels"
[[signal-processor]]
id = "level"
path = "{}"
[[channel]]
id = "levels"
capacity = 1
publish = true
[[module]]"#,
            level.display()
        ),
    );
    run_js(
        dir.path(),
        &config,
        r#"
const graph = SignalGraph.get("receiver");
const levels = Channel.get("levels");
await graph.start();
const b = await levels.recv();
const rms = new Float32Array(b.toUint8Array().buffer)[0];
// The first window contains equal parts of a full-amplitude sine and silence.
if (b.frames !== 1n || b.sampleRateHz !== 10 || b.position !== 0n || b.discontinuity ||
    !(rms > 0.47 && rms < 0.53)) throw Error("bad RMS " + rms);
if (await levels.recv().then(() => true, e => !(e instanceof ChannelClosedError)) || await graph.wait() !== "eof") throw Error("extra window");
"#,
    )
    .await
}
