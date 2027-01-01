# Recorder

Write a sequence of equally sized images to a new H.264/Matroska file or publish it over RTSP. Always await `close()` so that FFmpeg can flush pending frames and report any final errors.

## Configuration

Enable `media`. Configure an output path or RTSP URL in JS. With FFmpeg installed, run the following in a copy of [Hello World](../../getting-started.md) from a directory without `black.mkv`. It produces ten black frames, one second at 10 frames per second.

```js
const pixels = Tensor.fromShape([1, 48, 64, 3], { dtype: "uint8" });
const frame = Image.fromTensor(pixels, { layout: "NHWC" });
const writer = Recorder.builder().setUrl("black.mkv").setFrameRate(10).build();
try {
    for (let i = 0; i < 10; i++) await writer.record(frame);
} finally {
    await writer.close();
}
```

## JS API

| Call | Behavior |
|---|---|
| `Recorder.builder().setUrl(destination)` | Start a builder with a required nonempty local path or RTSP URL. |
| `builder.setUsername(name)`, `builder.setPassword(password)` | Set optional RTSP credentials as strings. |
| `builder.setFrameRate(fps)` | Set an integer rate from 1 through 1,000. The default is 25. |
| `builder.build()` | Create a session synchronously. The first frame starts the encoder. |
| `await writer.record(image)` | Pass an [Image](image.md) to the encoder. Wait for this call before recording another frame. |
| `await writer.close()` | Finish accepted frames and publish the file. Repeated calls return the same close result. |

Closing without any frames creates no file. An existing file is preserved and the recording fails. This differs from [File.write](../storage/file.md), which replaces the target.

### Timing

For local output, `fps` sets a fixed time step. Recording 20 frames at 10 fps produces two seconds of video, regardless of how quickly your loop finished.

For RTSP, capture timestamps survive channel transfer, cropping and drawing. The writer uses the time of recording for missing, repeated or out-of-order timestamps and keeps presentation times increasing. The configured rate sets the nominal rate and keyframe interval in frames.

## Errors

- `TypeError` indicates an invalid setting type or frame. `RangeError` indicates an invalid frame rate.
- `Error` can indicate a busy or closed session, a size change after the first frame, an existing destination or a failed encoder. Check the next write and the final close, since failures may surface after a frame was accepted.
- If the RTSP destination disconnects, the publication fails. Create a new recorder if the application should reconnect.

## See also

[Media](index.md) · [Grabber](grabber.md) · [Annotate a video](../../guides/video-processing.md)
