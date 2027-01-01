const graph = SignalGraph.get("replay");
const iq = Channel.get("iq");
await graph.start();
let total = 0n;
try {
    while (true) {
        let block;
        try {
            block = await iq.recv();
        } catch (error) {
            if (!(error instanceof ChannelClosedError)) throw error;
            break;
        }
        if (block.format !== "CS8") throw Error("Expected signed 8-bit I/Q");
        const samples = new Int8Array(block.toUint8Array().buffer);
        let power = 0;
        for (let i = 0; i < samples.length; i += 2) {
            power += samples[i] ** 2 + samples[i + 1] ** 2;
        }
        if (power / Number(block.frames) > 1024) {
            console.log("Burst at frame", block.position.toString());
        }
        total += block.frames;
    }
    console.log(await graph.wait(), total.toString(), "frames");
} finally {
    await graph.stop();
}
