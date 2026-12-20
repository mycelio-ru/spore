const radio = SignalDevice.get("hackrf");
const nfm = SignalProcessor.get("nfm_rx");
const receiver = SignalGraph.get("receiver");
const monitor = Channel.get("monitor_pcm");

await radio.setCenterFrequency(433_500_000);
await receiver.start();
const started = Date.now();
try {
    await nfm.set("squelch_db", -45);
    let received = 0;
    let gaps = 0;
    let frames = 0n;
    while (received < 300 && Instance.isRunning()) {
        let block;
        try {
            block = await monitor.recv();
        } catch (error) {
            if (!(error instanceof ChannelClosedError)) throw error;
            await receiver.wait();
            break;
        }
        if (!received) console.log("First PCM after start (ms)", Date.now() - started);
        if (block.discontinuity) gaps++;
        frames += block.frames;
        received++;
    }
    console.log("PCM blocks", received, "frames", String(frames), "monitor discontinuities", gaps);
} finally {
    await receiver.stop();
}
