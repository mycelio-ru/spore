import { transcribe, synthesize } from "./lib/speech.js";

const recordings = Channel.get("recordings");
const replies = Channel.get("replies");
const verify = Instance.getVar("verify");
while (Instance.isRunning()) {
    const message = await recordings.recv();
    const reply = Message.builder().setField("id", message.getField("id"));
    try {
        const start = Date.now();
        const pcm = new Float32Array(message.getField("pcm").toUint8Array().buffer);
        const text = await transcribe(pcm);
        const recognized = Date.now();
        if (verify) console.log("ASR", text);
        // The NFM TX limiter applies a fourfold gain.
        const voice = await synthesize(text, 0.9 / 4);
        if (voice) {
            reply.setField("pcm", Bytes.copyFrom(new Uint8Array(voice.buffer)));
            console.log("Speech ASR ms", recognized - start, "TTS ms", Date.now() - recognized,
                        "frames", voice.length);
        } else {
            console.log("Skipping empty or out-of-range speech");
        }
    } catch (error) {
        console.log("Skipping speech reply", String(error));
    }
    await replies.send(reply.build());
}
