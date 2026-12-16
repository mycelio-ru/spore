import {Yolo} from "./yolo.js";

const frames = Channel.get("frames");
const detector = new Yolo();
const threshold = Instance.getVar("min_confidence");
const outputFps = Instance.getVar("output_fps");
const recorder = Recorder.builder()
    .setUrl(Instance.getVar("publish_url"))
    .setFrameRate(outputFps)
    .build();

const metrics = Metric.get("system");
const inferenceTime = metrics.histogram("va_inference_seconds", {
    help: "Elapsed time for YOLO preprocessing, inference and detection decoding",
    buckets: [0.01, 0.02, 0.03, 0.04, 0.05, 0.06, 0.08, 0.1, 0.25, 0.5, 1],
});
const publishedFrames = metrics.intCounter("va_frames_total", {
    help: "Frames successfully published by simple-va",
    labelNames: ["stream"],
}).labels({stream: "annotated"});

let lastPublishedAt = 0;
metrics.pullingGauge("va_last_published_timestamp_seconds", {
    help: "Unix time of the last successfully published annotated frame",
}, () => lastPublishedAt);

let lastSlot;
try {
    while (Instance.isRunning()) {
        const image = (await frames.recv()).getField("frame");
        if (image === undefined) break;

        // Process at most one fresh frame in each output interval.
        const slot = Math.floor(Date.now() * outputFps / 1000);
        if (slot === lastSlot) continue;
        lastSlot = slot;

        const canvas = Canvas.builder().setImage(image).build();
        const counts = {person: 0, car: 0};
        const detections = await inferenceTime.time(() => detector.detect(image, threshold));
        for (const {label, x, y, width, height} of detections) {
            counts[label]++;
            canvas.addRectangle(x, y, width, height)
                .addText(x, Math.max(0, y - 16), label);
        }

        await recorder.record(canvas.commit());
        lastPublishedAt = Date.now() / 1000;
        publishedFrames.inc();
        const published = publishedFrames.get();
        if (published === 1n || published % 60n === 0n) {
            console.log(`frame=${published} person=${counts.person} car=${counts.car}`);
        }
    }
} finally {
    await recorder.close();
}
