use super::*;

const CAPTURE: &str = r#"
[[audio-input]]
id = "mic"
device = "null"
[[channel]]
id = "pcm"
policy = "block"
capacity = 1
publish = true
[[signal-graph]]
id = "meter"
[signal-graph.ports]
"audio-input.mic.pcm_out" = "pcm"
[[module]]
name = "receiver"
entrypoint = "receiver.js"
[[instance]]
id = "receiver"
module = "receiver"
[[instance.scheduler]]
min = 1
max = 1
[instance.scheduler.restart]
policy = "never"
"#;

#[tokio::test]
async fn capture_preserves_pcm_and_interrupts_backpressure_across_restarts() -> Result<()> {
    if unsafe { libloading::Library::new("libasound.so.2") }.is_err() {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    for (options, format, rate, scale, width) in [
        ("", "F32", 48000, 1, 4),
        ("format='S16'\nsample_rate='16kHz'", "S16", 16000, 32768, 2),
    ] {
        let config = CAPTURE.replace("[[channel]]", &format!("{options}\n[[channel]]"));
        run_js(
            dir.path(),
            &config,
            &format!(
                r#"
const graph = SignalGraph.get("meter");
await graph.start();
const pcm = Channel.get("pcm");
const old = await pcm.recv();
const next = await pcm.recv();
if (old.format !== "{format}" || old.sampleRateHz !== {rate} || old.channels !== 1 ||
    old.position !== 0n || old.frames <= 0n || next.position !== old.frames ||
    old.fullScale !== {scale} || old.centerHz !== undefined || old.timeNs !== undefined ||
    old.discontinuity || next.discontinuity) throw Error("wrong PCM metadata");
const stopped = graph.wait();
await graph.stop();
if (await stopped !== "stopped") throw Error("capture did not stop");
await graph.start();
const first = await Channel.get("pcm").recv();
if (first.position !== 0n || first.generation === old.generation ||
    old.toUint8Array().length !== Number(old.frames)*{width}) throw Error("stale capture");
await graph.stop();
"#
            ),
        )
        .await?;
    }
    let bad = CAPTURE.replace("device = \"null\"", "device = \"spore-absent-input\"");
    let err = run_js(dir.path(), &bad, "await SignalGraph.get('meter').start()")
        .await
        .unwrap_err();
    let err = format!("{err:#}");
    assert!(
        err.contains("audio-input 'mic'") && err.contains("spore-absent-input"),
        "{err}"
    );
    Ok(())
}

#[tokio::test]
async fn level_meter_agrees_with_input_and_rejects_bad_pcm_before_open() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let level = build_plugin("signal-processor-sdk", Some("level"))?;
    let config = include_str!("../../../../examples/project/meter/config.toml")
        .replace(
            "../../../target/debug/examples/liblevel.so",
            level.to_str().unwrap(),
        )
        .replace("meter.js", "receiver.js")
        .replace("device = \"default\"", "device = \"null\"");
    let start = "await SignalGraph.get('meter').start()";
    for (from, to, expected) in [
        ("channels = 1", "channels = 2", "mono"),
        ("F32", "S16", "signal-processor.level.pcm_in"),
        ("48kHz", "44.1kHz", "44100"),
    ] {
        let err = run_js(dir.path(), &config.replace(from, to), start)
            .await
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(
            err.contains("audio-input.mic.pcm_out") && err.contains(expected),
            "{err}"
        );
    }
    if unsafe { libloading::Library::new("libasound.so.2") }.is_ok() {
        run_js(
            dir.path(),
            &config,
            include_str!("../../../../examples/project/meter/meter.js"),
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn direct_audio_and_graph_exclude_each_other_and_reopen() -> Result<()> {
    if unsafe { libloading::Library::new("libasound.so.2") }.is_err() {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let config = format!("{CAPTURE}\n[[audio-output]]\nid='speaker'\ndevice='null'");
    run_js(
        dir.path(),
        &config,
        r#"
async function rejects(op, message) {
    try { await op } catch (e) {
        if (String(e).includes(message)) return;
        throw e;
    }
    throw Error("expected error " + message);
}
const mic = AudioInput.get("mic");
const speaker = AudioOutput.get("speaker");
const graph = SignalGraph.get("meter");
await rejects(mic.read(), "not open");
await mic.open();
await rejects(mic.open(), "already open");
await rejects(speaker.open(), "busy");
await rejects(graph.start(), "busy");
const packet = await AudioInput.get("mic").read();
if (mic.sampleRateHz !== 48000 || mic.format !== "F32" || mic.channels !== 1 ||
    speaker.format !== mic.format || !packet.frames || packet.discontinuity ||
    !(packet.data instanceof Bytes) || packet.data.byteLength !== packet.frames * 4)
    throw Error("invalid direct capture");
await Promise.all([mic.close(), mic.close()]);
await graph.start();
await rejects(mic.open(), "busy");
await rejects(speaker.open(), "busy");
await graph.stop();
await speaker.open();
await rejects(speaker.write(123), "Bytes");
await rejects(speaker.write(Bytes.copyFrom(new Uint8Array(3))), "whole PCM frames");
await speaker.write(packet.data);
await speaker.close();
await mic.open();
const read = mic.read().catch(e => { if (!String(e).includes("closing")) throw e });
await mic.close();
await read;
await mic.open();
await mic.close();
"#,
    )
    .await
}

#[tokio::test]
async fn failed_instance_releases_direct_audio_before_restart() -> Result<()> {
    if unsafe { libloading::Library::new("libasound.so.2") }.is_err() {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let config = r#"
[[audio-input]]
id="mic"
device="null"
format="S16"
sample_rate='16kHz'
[[channel]]
id="marker"
publish=true
capacity=1
[[module]]
name="receiver"
entrypoint="receiver.js"
[[instance]]
id="receiver"
module="receiver"
[[instance.scheduler]]
min=1
max=1
restart={policy="on_failure",delay='1ms',max_retries=1}
"#;
    run_js(
        dir.path(),
        config,
        r#"
const marker = Channel.get("marker");
const mic = AudioInput.get("mic");
await mic.open();
if (marker.tryRecv() === undefined) {
    await marker.send(Message.builder().build());
    throw Error("restart with an open device");
}
const chunk = await mic.read();
if (mic.format !== "S16" || mic.sampleRateHz !== 16000 || chunk.data.byteLength !== chunk.frames*2)
    throw Error("incorrect direct S16 capture");
await mic.close();
"#,
    )
    .await
}
