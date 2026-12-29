const radio = SignalDevice.get("radio");
const rx = SignalGraph.get("receiver");
const tx = SignalGraph.get("transmitter");
const nfm = SignalProcessor.get("nfm");
const file = Volume.get("scratch").get("reply.f32");
const txHz = Instance.getVar("tx_hz");
const squelch = Instance.getVar("squelch_db");
const seconds = Instance.getVar("max_seconds");
const mode = Instance.getVar("speech");
if (mode !== "true" && mode !== "false") throw Error("Expected true or false for speech");
const speech = mode === "true";
const helper = speech && Instance.getVar("helper");
const recordings = speech && Channel.get("recordings");
const replies = speech && Channel.get("replies");
let sequence = 0;
let pending = 0;
if (!Number.isSafeInteger(txHz) || txHz <= 0 ||
    !Number.isInteger(seconds) || seconds < 1 || seconds > 10) {
    throw Error("Expected positive tx_hz and max_seconds in 1..10");
}

const rate = 48000;
const limit = rate * seconds;
const openFrames = rate * 0.06;
const closeFrames = rate * 0.30;
const pause = rate * 0.10;
const tail = rate * 0.30;

function tone(hz) {
    const samples = new Float32Array(rate * 0.20);
    const ramp = rate * 0.005;
    for (let i = 0; i < samples.length; ++i) {
        const envelope = Math.min(1, i / ramp, (samples.length - 1 - i) / ramp);
        samples[i] = 0.12 * envelope * Math.sin(2 * Math.PI * hz * i / rate);
    }
    return samples;
}

const high = tone(1200), low = tone(600);
const offset = pause + high.length + pause;
const reply = new Float32Array(offset + (speech ? 15 * rate : limit) + pause + low.length + tail);
reply.set(high, pause);

async function notify(status) {
    if (helper && pending) {
        await recordings.send(Message.builder().setField("id", Codec.marshal(pending))
            .setField("status", Codec.marshal(status)).build());
    }
    pending = 0;
}

async function prepareReply(frames) {
    const lowStart = offset + frames + pause;
    const total = lowStart + low.length + tail;
    reply.fill(0, offset + frames, total);
    reply.set(low, lowStart);
    await file.write(new Uint8Array(reply.buffer, 0, total * 4));
}

async function record() {
    // PTT restarts RX with a new pair of stream handles.
    const audio = Channel.get("audio"), carrier = Channel.get("carrier");
    let length = 0, end = 0, quiet = 0, discard = false, ready = 0;
    while (Instance.isRunning()) {
        const pcm = await audio.recv();
        const mask = await carrier.recv();
        if (pcm.generation !== mask.generation || pcm.position !== mask.position ||
            pcm.frames !== mask.frames || pcm.sampleRateHz !== rate || pcm.format !== "F32" ||
            mask.sampleRateHz !== rate || mask.format !== "F32") {
            throw Error("Mismatched NFM audio and carrier");
        }
        if (pcm.discontinuity || mask.discontinuity) {
            if (pending) await notify("canceled");
            ready = 0;
            discard = true;
            length = end = quiet = 0;
        }
        const levels = new Float32Array(mask.toUint8Array().buffer);
        let open = 0;
        for (let i = 0; i < levels.length; ++i) open += levels[i];
        const threshold = length >= openFrames || discard ? 0.25 : 0.75;
        const busy = open >= levels.length * threshold;
        quiet = busy ? 0 : quiet + levels.length;
        // Keep draining RX while the other instance runs inference. A new
        // carrier invalidates the previous answer, even if it is already queued.
        if (busy && pending) {
            await notify("canceled");
            ready = 0;
        }
        if (pending && quiet >= closeFrames) {
            // Recheck the carrier after staging the file, including buffered RX blocks.
            if (ready) return ready;
            const result = replies.tryRecv();
            if (result && Codec.unmarshal(result.getField("id")) === pending) {
                if (helper && result.getField("ack")) {
                    await file.write(new Uint8Array(reply.buffer, 0, offset * 4));
                    ready = -1;
                    quiet = 0;
                    continue;
                }
                const data = result.getField("pcm");
                if (!helper || !data) pending = 0;
                if (!data) continue;
                const voice = new Float32Array(data.toUint8Array().buffer);
                if (!voice.length || voice.length > 15 * rate) throw Error("Invalid speech length");
                reply.set(voice, offset);
                if (!helper) return voice.length;
                await prepareReply(voice.length);
                ready = voice.length;
                quiet = 0;
                continue;
            }
        }
        if (discard) {
            if (quiet >= closeFrames) discard = false;
            continue;
        }
        if (!busy && length < openFrames) {
            length = 0;
            continue;
        }
        if (quiet >= closeFrames) {
            if (!speech) return end;
            pending = ++sequence;
            const raw = new Uint8Array(reply.buffer, offset * 4, end * 4);
            await recordings.send(Message.builder().setField("id", Codec.marshal(pending))
                .setField("pcm", Bytes.copyFrom(raw)).build());
            length = end = 0;
            continue;
        }
        // Keep listening after the limit. Never key up over the current speaker.
        if (length < limit) {
            const samples = new Float32Array(pcm.toUint8Array().buffer);
            const count = Math.min(samples.length, limit - length);
            if (speech) {
                reply.set(samples.subarray(0, count), offset + length);
            } else {
                // Compensate for the fourfold gain before the NFM TX limiter.
                for (let i = 0; i < count; ++i) reply[offset + length + i] = 0.25 * samples[i];
            }
            length += count;
        }
        if (busy) end = length;
    }
    return 0;
}

await radio.setCenterFrequency(Instance.getVar("rx_center_hz"));
await nfm.set("squelch_db", squelch);
await rx.start();
try {
    while (Instance.isRunning()) {
        const frames = await record();
        if (!frames || !Instance.isRunning()) break;
        if (!helper) await prepareReply(frames);
        if (!Instance.isRunning()) break;
        if (frames < 0) console.log("Radio acknowledgement", pending);
        else console.log("Echo reply", frames, "frames");
        await radio.ptt("transmitter", txHz);
        try {
            if (await tx.wait() !== "eof") throw Error("Interrupted echo");
        } finally {
            await radio.ptt(null);
        }
        if (helper && frames > 0) await notify("sent");
        await nfm.set("squelch_db", squelch);
        await file.write(new Uint8Array(0));
        console.log("Echo complete, listening");
    }
} finally {
    await rx.stop();
}
