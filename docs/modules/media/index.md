# Media

A video pipeline moves immutable images between a reader, a processing step and a writer. Audio uses packets of raw samples. Use the [video project](../../guides/video-processing.md) to run a complete pipeline with a local test pattern.

| Task | API |
|---|---|
| Decode frames from a file or RTSP stream | [Grabber](grabber.md) |
| Write H.264 video to a new file or RTSP destination | [Recorder](recorder.md) |
| Convert between JPEG, RGB pixels and model inputs | [Image](image.md) |
| Crop, draw boxes and add labels | [Canvas](canvas.md) |
| Capture PCM samples | [AudioInput](audio-input.md) |
| Play PCM samples | [AudioOutput](audio-output.md) |

Use the `media` [capability](../index.md#capabilities) for Grabber and Recorder, `canvas` for drawing, and `audio` for direct audio I/O. Both `media` and `canvas` include `image`. For JPEG and tensor conversions alone, enable `image`.

If a frame needs to travel to another instance, use an image [channel](../messaging/channel.md) or a [message](../messaging/message.md) containing the image and metadata. No JPEG conversion is required. Await each operation on a session and close it in `finally`.
