# Annotate a video

[Example project](../../examples/projects/video-processing/)

Create a two-second clip, draw a rectangle and a frame number on each image, then save a new video. This example uses a generated test pattern. You need Spore and FFmpeg with `libx264`. No camera, model or streaming server is required.

## Prepare the input

From the repository root, open `examples/projects/video-processing/`. Generate the input once in that directory.

```sh
ffmpeg -v error -f lavfi -i testsrc2=size=320x180:rate=10 -frames:v 20 -c:v libx264 source.mkv
```

The clip has 20 frames at 10 frames per second. The project keeps input and output filenames in the instance group's variables.

```toml
[logging]
level = "info"

[runtime]
module_dir = "./src"

[[module]]
name = "annotate"
entrypoint = "main.js"

[[instance]]
id = "video"
module = "annotate"

[[instance.vars]]
source = "source.mkv"
output = "marked.mkv"
```

## Process each frame

Open `src/main.js`. A single instance reads, annotates and records one frame at a time.

```js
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
```

1. [Grabber](../modules/media/grabber.md) returns an immutable image, or `undefined` when the input ends.
2. [Canvas](../modules/media/canvas.md) draws in image coordinates. The rectangle starts at pixel `(40, 35)` and measures 240 by 110 pixels. The label sits five pixels inside it. `commit()` returns the annotated image.
3. [Recorder](../modules/media/recorder.md) accepts that image. Await the write before reading the next frame to keep the number of images in flight small.
4. The nested `finally` blocks close both sessions even if closing the reader fails. The completion log follows the encoder flush.

## Check the recording

From the same directory, run the server.

```sh
spore serve
```

Wait for `Recorded 20 frames`, press Ctrl+C and open `marked.mkv`. Look for a white rectangle and labels from `Frame 1` through `Frame 20`. If FFprobe is installed, check the stream properties too.

```sh
ffprobe -v error -select_streams v:0 -count_frames -show_entries stream=codec_name,width,height,nb_read_frames,avg_frame_rate marked.mkv
```

Expect H.264, 320 × 180 pixels, a frame rate of `10/1` and `nb_read_frames=20`. A different frame rate changes playback speed even when the frame count is correct.

Move the previous output aside or change `output` before running again. Recorder preserves an existing destination file. If you substitute a smaller input, adjust the rectangle to fit the new frame.

See [Image](../modules/media/image.md) to prepare a frame for inference and [messaging](../modules/messaging/index.md) to separate capture and recording across instances.
