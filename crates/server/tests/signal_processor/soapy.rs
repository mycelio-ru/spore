use super::*;

const GRAPH: &str = r#"
[[signal-device]]
id = "rx"
backend = "soapy"
[signal-device.options]
driver = "spore_test"
serial = "0007"
profile = "narrow"

[[signal-processor]]
id = "nfm"
path = "libnfm.so"
[signal-processor.params]
freq = '433512500Hz'

[[channel]]
id = "iq"
capacity = 1
[[pipe]]
src = "iq"
dst = ["input", "tap"]
[[channel]]
id = "input"
capacity = 1
[[channel]]
id = "tap"
capacity = 1
publish = true
[[channel]]
id = "pcm"
capacity = 1
publish = true

[[signal-graph]]
id = "receiver"
[signal-graph.ports]
"signal-device.rx.iq_out" = "iq"
"signal-processor.nfm.iq_in" = "input"
"signal-processor.nfm.audio_out" = "pcm"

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

const START: &str = r#"
const graph = SignalGraph.get("receiver");
const rx = SignalDevice.get("rx");
await rx.setCenterFrequency(433500123);
await graph.start();
"#;

#[tokio::test]
#[ignore = "requires C++17 and SoapySDR 0.8 development files"]
async fn swap_soapy_receivers_and_recover_after_disconnect() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let driver = dir.path().join("receiver.so");
    let cc = Command::new("c++")
        .args(["-std=c++17", "-shared", "-fPIC"])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/soapy/receiver.cc"))
        .args(["-lSoapySDR", "-o"])
        .arg(&driver)
        .output()?;
    anyhow::ensure!(
        cc.status.success(),
        "{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    // The test driver registers with the same libSoapySDR used by the production adapter.
    let _driver = unsafe { libloading::Library::new(driver)? };
    let nfm = build_plugin("nfm", None)?;
    let config = |profile: &str| {
        GRAPH
            .replace("narrow", profile)
            .replace("libnfm.so", nfm.to_str().unwrap())
    };

    for (profile, rate) in [
        ("wide", 12000000),
        ("narrow", 2400000),
        ("overflow", 2400000),
    ] {
        let js = format!(
            "{START}const rate = {rate}, overflow = {};",
            profile == "overflow"
        ) + r#"
const iq = Channel.get("tap"), pcm = Channel.get("pcm");
let position = 0n, frames = 0, power = 0, crossings = 0, previous = 0;
for (let i = 0; i < 8; ++i) {
    const raw = await iq.recv();
    const audio = await pcm.recv();
    if (raw.sampleRateHz !== rate || raw.centerHz !== 433500000 || raw.format !== "CS8" ||
        raw.fullScale !== 128 || raw.position !== position ||
        raw.frames !== BigInt(rate/200 + (i%2 ? -1 : 1)) ||
        raw.timeNs !== BigInt(1000000000 + Math.round(Number(position)*1e9/rate)))
        throw Error("incorrect device readback");
    if (raw.discontinuity !== (overflow && !i) || raw.lostFrames !== undefined ||
        audio.discontinuity !== raw.discontinuity || audio.position !== BigInt(frames) ||
        audio.sampleRateHz !== 48000 || audio.frames !== 240n)
        throw Error("incorrect framing");
    position += raw.frames;
    for (const sample of new Float32Array(audio.toUint8Array().buffer)) {
        if (frames++ >= 240) {
            power += sample * sample;
            if (previous <= 0 && sample > 0) ++crossings;
        }
        previous = sample;
    }
}
const rms = Math.sqrt(power / (frames - 240));
if (!(rms > 0.66 && rms < 0.75) || Math.abs(crossings - 35) > 1)
    throw Error("bad tone " + rms + " " + crossings);
await graph.stop();
"#;
        run_js(dir.path(), &config(profile), &js)
            .await
            .with_context(|| profile)?;
    }

    for (profile, expected) in [
        ("unsigned", "CU8"),
        ("rate", "device offers 1000000 Hz"),
        ("scale", "incompatible native CS8 full scale 127"),
        (
            "rounded",
            "requested 2400000 Hz, device selected 2400001 Hz",
        ),
    ] {
        let error = run_js(dir.path(), &config(profile), START)
            .await
            .unwrap_err();
        let err = format!("{error:#}");
        assert!(
            err.contains("signal-device.rx.iq_out")
                && err.contains("signal-processor.nfm.iq_in")
                && err.contains(expected),
            "{profile}: {err}"
        );
    }

    for (profile, cause) in [
        ("disconnect", "receiver unplugged"),
        ("corrupt", "CORRUPTION"),
    ] {
        let js = format!("{START}const cause = '{cause}';")
            + r#"
const failure = await graph.wait().then(() => "", e => String(e));
if (!failure.includes("signal-device 'rx'") || !failure.includes(cause))
    throw Error("missing device failure: " + failure);
await rx.setCenterFrequency(433510000);
await graph.start();
const block = await Channel.get("tap").recv();
if (block.position !== 0n || block.centerHz !== 433510000 || block.generation < 2n)
    throw Error("no fresh stream after disconnect");
await graph.stop();
"#;
        run_js(dir.path(), &config(profile), &js)
            .await
            .with_context(|| profile)?;
    }
    check_transmitter(dir.path(), &config("narrow")).await
}

const TX: &str = r#"
[[signal-device]]
id = "recording"
backend = "sigmf"
[signal-device.options]
path = "tone.sigmf-meta"
zero_code = 0.0
full_scale = 128.0
block_frames = 997

[[channel]]
id = "baseband"
capacity = 1
[[pipe]]
src = "baseband"
dst = ["wire", "gate"]
[[channel]]
id = "wire"
capacity = 0
[[channel]]
id = "gate"
capacity = 0
publish = true

[[signal-graph]]
id = "transmitter"
[signal-graph.ports]
"signal-device.recording.iq_out" = "baseband"
"signal-device.rx.iq_in" = "wire"
"#;

const HANDLES: &str = r#"
const tx = SignalGraph.get("transmitter"), radio = SignalDevice.get("rx");
const press = () => radio.ptt("transmitter", 433512000);
const gate = Channel.get("gate");
const reject = async (p, cause) => {
    const message = await p.then(() => "", e => String(e));
    if (!message.includes(cause)) throw Error("expected " + cause + ", got " + message);
};
"#;

fn tx_config() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../nfm/fixtures/tone.sigmf-meta");
    TX.replace("tone.sigmf-meta", path.to_str().unwrap())
}

#[tokio::test]
async fn transmission_requires_explicit_ptt_and_a_matching_device() -> Result<()> {
    let dir = tempfile::tempdir()?;
    // No hardware or driver is needed for these refusals.
    let config = r#"
[[signal-device]]
id = "rx"
backend = "soapy"
[signal-device.options]
driver = "spore_missing"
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
"#
    .to_owned()
        + &tx_config();
    run_js(
        dir.path(),
        &config,
        &(HANDLES.to_owned()
            + r#"
await reject(tx.start(), "explicit");
await reject(radio.ptt("missing", 433512000), "unknown graph");
await reject(SignalDevice.get("recording").ptt("transmitter", 433512000), "no TX port");
for (const hz of [NaN, Infinity, -1, 0]) await reject(radio.ptt("transmitter", hz), "positive");
await radio.ptt(null);
await reject(tx.wait(), "no successful start");
"#),
    )
    .await?;
    for (extra, cause) in [
        (
            "'signal-device.rx.iq_out' = 'baseband'",
            "cannot receive and transmit",
        ),
        ("'signal-device.recording.iq_in' = 'wire'", "read-only"),
    ] {
        let err = prepare(dir.path(), &format!("{config}\n{extra}"))
            .await
            .err()
            .unwrap();
        assert!(format!("{err:#}").contains(cause), "{err:#}");
    }
    Ok(())
}

async fn check_transmitter(dir: &Path, rx: &str) -> Result<()> {
    let config = |profile: &str, name: &str| {
        let path = dir.join(name);
        rx.replace(
            "profile = \"narrow\"",
            &format!("profile = '{profile}'\ntrace = '{}'", path.display()),
        ) + &tx_config()
    };
    let trace = |name| std::fs::read_to_string(dir.join(name));
    let both = HANDLES.to_owned() + START;
    let resume = r#"
const next = await Channel.get("tap").recv();
if (next.centerHz !== 433500000 || next.position !== 0n || next.generation <= first.generation)
    throw Error("RX not restored");
await graph.stop();
"#;
    run_js(dir, &config("narrow", "roundtrip"), &(both.clone() + r#"
const first = await Channel.get("tap").recv();
const ended = graph.wait();
await press();
if (await ended !== "stopped") throw Error("RX did not stop");
await reject(tx.start(), "explicit");
await reject(press(), "already active");
await reject(graph.start(), "different bindings");
await reject(radio.setCenterFrequency(400), "stop all graphs");
try { while (true) await gate.recv(); } catch (e) { if (!(e instanceof ChannelClosedError)) throw e; }
if (await tx.wait() !== "eof") throw Error("expected TX EOF");
"# + resume)).await?;
    let rx_cycle = "setup rx\nstart rx\nstop rx\nclose rx\n";
    let tx_cycle = "setup tx\nstart tx\nstop tx\nclose tx\n";
    assert_eq!(
        trace("roundtrip")?,
        format!("{rx_cycle}{tx_cycle}{rx_cycle}")
    );
    let written = std::fs::read(dir.join("roundtrip.cs8"))?;
    assert!(
        written == include_bytes!("../../../nfm/fixtures/tone.sigmf-data"),
        "partial TX write lost or repeated data"
    );

    for (name, action) in [
        ("release", "await radio.ptt(null); await radio.ptt(null);"),
        ("stop", "await tx.stop();"),
    ] {
        run_js(
            dir,
            &config("narrow", name),
            &(both.clone()
                + r#"
const first = await Channel.get("tap").recv();
await press();
await gate.recv(); await gate.recv();
"# + action + "\nif (await tx.wait() !== 'stopped') throw Error('missing stop');\n"
                + resume),
        )
        .await?;
        assert_eq!(trace(name)?, format!("{rx_cycle}{tx_cycle}{rx_cycle}"));
    }
    for (profile, cause) in [
        ("unplug", "transmitter unplugged"),
        ("async_error", "CORRUPTION"),
        ("stall", "TX timed out"),
        ("starve", "TX input timed out"),
    ] {
        run_js(
            dir,
            &config(profile, profile),
            &(both.clone()
                + r#"
const first = await Channel.get("tap").recv();
await press(); await gate.recv();
"# + &format!("await reject(tx.wait(), '{cause}');")
                + resume),
        )
        .await?;
        assert_eq!(trace(profile)?, format!("{rx_cycle}{tx_cycle}{rx_cycle}"));
    }
    for (profile, call) in [
        ("rx_only", "await reject(press(), 'no TX channels');"),
        ("badgain", "await reject(press(), 'gain mismatch');"),
        (
            "rounded_tx",
            "await reject(radio.ptt('transmitter',433512100), 'center mismatch');",
        ),
    ] {
        run_js(
            dir,
            &config(profile, profile),
            &(both.clone() + "const first = await Channel.get('tap').recv();" + call + resume),
        )
        .await?;
        assert_eq!(trace(profile)?, rx_cycle.repeat(2));
    }

    run_js(
        dir,
        &config("narrow", "abandon"),
        &(HANDLES.to_owned() + "await press(); await gate.recv(); await gate.recv();"),
    )
    .await?;
    assert_eq!(trace("abandon")?, tx_cycle);
    run_js(
        dir,
        &config("narrow", "idle"),
        &(HANDLES.to_owned() + "await press(); await radio.ptt(null);"),
    )
    .await?;
    assert_eq!(trace("idle")?, "setup tx\nclose tx\n");

    run_js(
        dir,
        &config("narrow", "repeat"),
        &(both.clone()
            + r#"
await press();
await graph.stop();
await radio.ptt(null);
await press();
const next = Channel.get("gate");
await next.recv(); await next.recv();
await radio.ptt(null);
if (await tx.wait() !== "stopped") throw Error("missing second stop");
"#),
    )
    .await?;
    assert_eq!(
        trace("repeat")?,
        format!("{rx_cycle}setup tx\nclose tx\n{tx_cycle}")
    );

    let shared = config("narrow", "shared")
        + r#"
[[signal-graph]]
id = "other"
[signal-graph.ports]
"signal-device.rx.iq_out" = "iq"
"signal-processor.nfm.iq_in" = "input"
"signal-processor.nfm.audio_out" = "pcm"
"#;
    run_js(
        dir,
        &shared,
        &(both.clone()
            + r#"
const other = SignalGraph.get("other");
await other.start();
await reject(press(), "shared RX");
await other.stop();
if ((await Channel.get("tap").recv()).position !== 0n) throw Error("shared RX lost");
await graph.stop();
"#),
    )
    .await?;
    assert_eq!(trace("shared")?, rx_cycle);

    run_js(
        dir,
        &config("stop_error", "retry"),
        &(HANDLES.to_owned()
            + r#"
await press(); await gate.recv(); await gate.recv();
await reject(radio.ptt(null), "deactivate TX");
await reject(tx.wait(), "deactivate TX");
"#),
    )
    .await
    .with_context(|| format!("failed shutdown: {:?}", trace("retry")))?;
    assert_eq!(
        trace("retry")?,
        "setup tx\nstart tx\nstop tx\nstop tx\nclose tx\n"
    );

    // A shutdown while the sink is starved must never restart the paused receiver.
    let stopping =
        config("narrow", "shutdown") + "\n[[channel]]\nid='ready'\ncapacity=1\npublish=true\n";
    std::fs::write(
        dir.join("receiver.js"),
        both + r#"
await press(); await gate.recv(); await gate.recv();
await Channel.get("ready").send(Message.builder().build());
await tx.wait();
"#,
    )?;
    let builder = Builder::new(toml::from_str::<ConfigFile>(&stopping)?.resolve(dir)?);
    let ready = builder.runtime.channel("ready").unwrap();
    let (shutdown, mut stop) = watch::channel(false);
    let run = builder.run(stop.clone());
    let signal = async {
        assert!(ready.wait_readable(&mut stop).await);
        shutdown.send_replace(true);
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        tokio::join!(run, signal)
    })
    .await?;
    result?;
    assert_eq!(trace("shutdown")?, format!("{rx_cycle}{tx_cycle}"));

    let source = build_plugin("nfm", Some("pcm_file"))?;
    let tx = build_plugin("nfm", Some("nfm_tx"))?;
    let pcm = dir.join("input.f32");
    let chain = config("narrow", "voice").replace(
        "\"signal-device.recording.iq_out\" = \"baseband\"",
        r#"
"signal-processor.file.pcm_out" = "speech"
"signal-processor.modulator.pcm_in" = "speech"
"signal-processor.modulator.iq_out" = "baseband""#,
    ) + "\n[[channel]]\nid='speech'\ncapacity=1\n"
        + &processor(
            "file",
            source.to_str().unwrap(),
            &format!("path='{}'", pcm.display()),
        )
        + &processor("modulator", tx.to_str().unwrap(), "");
    let samples: Vec<_> = (0..1001)
        .flat_map(|i| (0.1 * (i as f32 * 0.13).sin()).to_ne_bytes())
        .collect();
    std::fs::write(pcm, samples)?;
    run_js(dir, &chain, &(HANDLES.to_owned() + r#"
await press();
try { while (true) await gate.recv(); } catch (e) { if (!(e instanceof ChannelClosedError)) throw e; }
if (await tx.wait() !== "eof") throw Error("missing NFM EOF");
"#)).await?;
    let written = std::fs::read(dir.join("voice.cs8"))?;
    assert_eq!(written.len(), 1001 * 250 * 2);
    assert!(written.iter().any(|&v| v != 0));
    assert_eq!(trace("voice")?, tx_cycle);

    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/hackrf-tx");
    let tone = Path::new(env!("CARGO_MANIFEST_DIR")).join("../nfm/fixtures/tone.sigmf-meta");
    let bench = std::fs::read_to_string(example.join("ptt.toml"))?
        .replace("voice.sigmf-meta", tone.to_str().unwrap())
        .replace("ptt.js", "receiver.js")
        .replace(
            "driver = \"hackrf\"",
            &format!(
                "driver = 'spore_test'\nprofile = 'bench'\ntrace = '{}'",
                dir.join("bench").display()
            ),
        )
        .replace("${SPORE_SERIAL}", "0007")
        .replace("${SPORE_TX_HZ}", "433512000");
    assert!(bench.contains("driver = 'spore_test'"));
    run_js(
        dir,
        &bench,
        &std::fs::read_to_string(example.join("ptt.js"))?,
    )
    .await?;
    assert_eq!(
        trace("bench")?,
        format!("{rx_cycle}setup tx\nstart tx\nunderflow\nstop tx\nclose tx\n{rx_cycle}")
    );
    assert!(
        std::fs::read(dir.join("bench.cs8"))? == std::fs::read(tone.with_extension("sigmf-data"))?
    );
    Ok(())
}
