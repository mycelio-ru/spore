const frames = Channel.get("frames");
const recorder = Recorder.builder().setUrl(Instance.getVar("publish_url")).build();
const delay = Instance.getVar("consumer_delay_ms") ?? 0;
const timer = delay > 0 ? new Int32Array(new SharedArrayBuffer(4)) : undefined;
try {
    while (Instance.isRunning()) {
        let value;
        try {
            value = await frames.recv();
        } catch (error) {
            if (!(error instanceof ChannelClosedError)) throw error;
            break;
        }
        const image = frames.type === "image" ? value : value.getField("frame");
        if (image === undefined) break;
        if (timer) await Atomics.waitAsync(timer, 0, 0, delay).value;
        await recorder.record(image);
    }
} finally {
    await recorder.close();
}
