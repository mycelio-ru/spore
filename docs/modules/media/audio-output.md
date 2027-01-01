# AudioOutput

Send whole PCM frames to an ALSA playback device. This example writes silence to the virtual `null` device and produces no audible output.

## Configuration

Enable `audio`. Append the following to the [Hello World configuration](../../getting-started.md) on a Linux host with ALSA.

```toml
[[audio-output]]
id = "speaker"
device = "null"
format = "S16"
sample_rate = "48kHz"
channels = 2
```

| Name | Type | Required | Direct access default | Description |
|---|---|---|---|---|
| `id` | string | Yes | — | Output name |
| `device` | string | No | `"default"` | ALSA device name |
| `format` | string | No | `"F32"` | `"F32"` or `"S16"` in host byte order |
| `sample_rate` | frequency | No | `"48kHz"` | Positive sample rate |
| `channels` | integer | No | `1` | Positive channel count, interleaved within each frame |

For [graph use](../signal/graph.md#configuration), connect `audio-output.speaker.pcm_in`. An omitted graph format permits either supported PCM format.

## JS API

Replace `src/main.js` with this example. At 48 kHz, 480 frames represent 10 milliseconds. Each stereo frame contains two 16-bit samples, so the log shows `1920` bytes.

```js
const speaker = AudioOutput.get("speaker");
const data = Bytes.copyFrom(new Uint8Array(480 * speaker.channels * 2));
await speaker.open();
try {
    await speaker.write(data);
    console.log(data.byteLength);
} finally {
    await speaker.close();
}
```

`AudioOutput.get(id)` returns a handle with `format`, `sampleRateHz` and `channels`. Await `open()` before writing. `await speaker.write(data)` resolves after ALSA accepts all frames. Pass nonempty [Bytes](../data/bytes.md) containing whole frames. Spore performs no format or rate conversion. Check all three settings before forwarding [input packets](audio-input.md).

One session allows one pending transfer. Await `close()` to interrupt a pending transfer, drain accepted output and release the device. Repeated closes are safe. Instance exit, failure or shutdown can interrupt remaining playback.

## Errors

An unknown output ID throws `ReferenceError`. Passing a typed array directly to `write` rejects with `TypeError`. An unavailable or busy device, a closed session and incomplete frames cause `Error`. Verify that byte length is divisible by the number of channels times the sample size, two bytes for S16 or four for F32.

## See also

[Media](index.md) · [Device sharing](audio-input.md#lifecycle) · [Bytes](../data/bytes.md)
