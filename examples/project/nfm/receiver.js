const receiver = SignalGraph.get("receiver");
const nfm = SignalProcessor.get("nfm");
const audio = Channel.get("pcm");

await nfm.set("squelch_db", -36);
await receiver.start();
let frames = 0n;
while (true) {
    let block;
    try {
        block = await audio.recv();
    } catch (error) {
        if (!(error instanceof ChannelClosedError)) throw error;
        break;
    }
    frames += block.frames;
}
console.log("NFM", await receiver.wait(), "PCM frames", frames.toString());
