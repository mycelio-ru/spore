const frames = Channel.get("frames");
const url = Instance.getVar("camera_url");
let grabber;
try {
    if (!url) throw new Error("Set camera_url in the media example configuration");
    grabber = Grabber.builder().setUrl(url).build();
    while (Instance.isRunning()) {
        const image = await grabber.grab();
        if (image === undefined) break;
        await frames.send(frames.type === "image" ? image : Message.builder().setField("frame", image).build());
    }
} finally {
    try {
        if (grabber) await grabber.close();
    } finally {
        if (frames.type === "image") frames.close();
        else await frames.send(Message.builder().build());
    }
}
