const meter = SignalGraph.get("meter");
const levels = Channel.get("levels");
await meter.start();
try {
    for (let i = 0; i < 30 && Instance.isRunning(); i++) {
        let block;
        try {
            block = await levels.recv();
        } catch (error) {
            if (!(error instanceof ChannelClosedError)) throw error;
            break;
        }
        const rms = new Float32Array(block.toUint8Array().buffer)[0];
        console.log("RMS", rms, "discontinuity", block.discontinuity);
    }
} finally {
    await meter.stop();
}
