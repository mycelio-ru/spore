# Grabber

Read one decoded [image](image.md) at a time from a video file or RTSP source. This example uses `source.mkv` from the [video guide](../../guides/video-processing.md#prepare-the-input). Replace the project's entry file to print `320 180 rgb8`.

```js
const reader = Grabber.builder().setUrl("source.mkv").build();
try {
    const frame = await reader.grab();
    if (frame !== undefined) console.log(frame.width, frame.height, frame.format);
} finally {
    await reader.close();
}
```

## Configuration

Enable `media`. The builder takes a direct filesystem path or RTSP URL. Run from the directory containing a relative input path. No TOML resource is required. Use [instance variables](../runtime/instance.md#configuration) to change sources between runs.

## JS API

| Call | Behavior |
|---|---|
| `Grabber.builder()` | Start a new configuration. |
| `builder.setUrl(source)` | Set a required nonempty string, either a local path or an `rtsp://` URL. |
| `builder.setUsername(name)`, `builder.setPassword(password)` | Set optional RTSP credentials as strings before building. |
| `builder.build()` | Create a session synchronously. Input opens on the first read. |
| `await reader.grab()` | Return the next image or `undefined` at the end of a file. |
| `await reader.close()` | Interrupt any pending read and release the session. Repeat calls return the previous close result. |

### RTSP reconnects

A transient disconnection keeps the current `grab()` pending through reconnect attempts. Each attempt can wait up to 8 seconds for a frame. The total budget per call is 25 seconds. Delays grow from 250 milliseconds to 2 seconds. A complete decoded frame gets a timestamp from the host's monotonic clock.

## Errors

An empty source or non-string setting causes `TypeError`. Invalid URLs or credentials on a local path cause `Error`. A read rejects with `Error` on a busy or closed session, a format or authentication failure, or an exhausted reconnect budget. Allow one read at a time. After a terminal failure, close the session and build a new reader to retry.

## See also

[Media](index.md) · [Recorder timing](recorder.md#timing) · [Annotate a video](../../guides/video-processing.md)
