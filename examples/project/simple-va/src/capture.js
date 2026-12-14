const frames = Channel.get("frames");
const url = Instance.getVar("camera_url");

async function capture() {
    const grabber = Grabber.builder().setUrl(url).build();
    try {
        while (Instance.isRunning()) {
            const image = await grabber.grab();
            if (image === undefined) break;
            await frames.send(Message.builder().setField("frame", image).build());
        }
    } finally {
        await grabber.close();
    }
}

// Keep the publisher attached to the channel while the source reconnects.
const maxRetries = 3;
const timer = new Int32Array(new SharedArrayBuffer(4));
try {
    for (let attempt = 0; Instance.isRunning(); attempt++) {
        try {
            await capture();
            break;
        } catch (error) {
            if (attempt === maxRetries) throw error;
            console.log(`Camera retry ${attempt + 1}/${maxRetries}: ${error.message}`);
            await Atomics.waitAsync(timer, 0, 0, 1000).value;
        }
    }
} finally {
    await frames.send(Message.builder().build());
}
