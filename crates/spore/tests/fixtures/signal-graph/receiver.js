const graph = SignalGraph.get("receiver");
const source = SignalProcessor.get("source");
const monitor = Channel.get("monitor");

await graph.start();
await source.set("emit", 0.25);
await source.set("finish", true);
if (await graph.wait() !== "eof") throw Error("expected EOF");

const block = await monitor.recv();
const samples = new Float32Array(block.toUint8Array().buffer);
if (block.format !== "F32" || block.frames !== 1n || samples[0] !== 0.25) {
    throw Error("unexpected PCM block");
}
if (await monitor.recv().then(() => true, e => !(e instanceof ChannelClosedError))) throw Error("monitor is still open");
console.log("received PCM", samples[0]);
