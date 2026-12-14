import {Yolo} from "./yolo.js";

const frames = Channel.get("frames");
const detector = new Yolo();
const threshold = Instance.getVar("min_confidence");
const recorder = Recorder.builder()
    .setUrl(Instance.getVar("publish_url"))
    .setFrameRate(Instance.getVar("output_fps"))
    .build();

let published = 0;
try {
    while (Instance.isRunning()) {
        const image = (await frames.recv()).getField("frame");
        if (image === undefined) break;

        const canvas = Canvas.builder().setImage(image).build();
        const counts = {person: 0, car: 0};
        for (const {label, x, y, width, height} of await detector.detect(image, threshold)) {
            counts[label]++;
            canvas.addRectangle(x, y, width, height)
                .addText(x, Math.max(0, y - 16), label);
        }

        await recorder.record(canvas.commit());
        published++;
        if (published === 1 || published % 60 === 0) {
            console.log(`frame=${published} person=${counts.person} car=${counts.car}`);
        }
    }
} finally {
    await recorder.close();
}
