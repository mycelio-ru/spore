const reader = Grabber.builder().setUrl(Instance.getVar("source")).build();
const writer = Recorder.builder().setUrl(Instance.getVar("output")).setFrameRate(10).build();
let count = 0;
try {
    while (Instance.isRunning()) {
        const image = await reader.grab();
        if (image === undefined) break;
        const canvas = Canvas.builder().setImage(image).build();
        canvas.addRectangle(40, 35, 240, 110);
        canvas.addText(45, 40, "Frame " + (count + 1));
        await writer.record(canvas.commit());
        count++;
    }
} finally {
    try {
        await reader.close();
    } finally {
        await writer.close();
    }
}
console.log("Recorded", count, "frames");
