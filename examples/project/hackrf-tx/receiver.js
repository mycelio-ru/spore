// Compare the demodulated audio with the filtered speech at the modulator input.
const reference = await Volume.get("reference").get("voice.f32").read();
const expected = new Float32Array(reference.buffer, reference.byteOffset, reference.byteLength / 4);
const audio = new Float32Array(expected.length);
const graph = SignalGraph.get("receiver");
const pcm = Channel.get("pcm");
await SignalProcessor.get("nfm").set("squelch_db", -36);
await graph.start();

let frames = 0;
while (true) {
    let block;
    try {
        block = await pcm.recv();
    } catch (error) {
        if (!(error instanceof ChannelClosedError)) throw error;
        break;
    }
    if (block.discontinuity || block.position !== BigInt(frames) ||
        block.format !== "F32" || block.sampleRateHz !== 48000) {
        throw Error("Unexpected PCM mode or gap at frame " + frames);
    }
    const samples = new Float32Array(block.toUint8Array().buffer);
    if (samples.some(x => !(Math.abs(x) < 1))) {
        throw Error("Clipped or invalid PCM in block at frame " + frames);
    }
    audio.set(samples, frames);
    frames += samples.length;
}
if (await graph.wait() !== "eof" || frames !== expected.length) {
    throw Error("Incomplete PCM output, got " + frames + " frames");
}

// Find the receiver filter delay on a subset, then check every aligned sample.
function correlation(delay, step) {
    let cross = 0, input = 0, output = 0;
    for (let i = delay; i < frames; i += step) {
        const x = expected[i - delay], y = audio[i];
        cross += x * y;
        input += x * x;
        output += y * y;
    }
    return input && output ? cross / Math.sqrt(input * output) : 0;
}

let delay = 0, best = -1;
for (let lag = 0; lag < 60; lag++) {
    const score = correlation(lag, 31);
    if (score > best) {
        best = score;
        delay = lag;
    }
}
const score = correlation(delay, 1);
if (!(score > 0.97)) throw Error("Bad voice correlation " + score);
console.log("NFM voice verified", frames, "frames, delay", delay, "correlation", score);
