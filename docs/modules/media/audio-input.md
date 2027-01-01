# AudioInput

Capture PCM packets from an ALSA device with the `audio` capability. Direct access works without a signal graph. The example uses the virtual `null` device so it runs without a microphone.

## Configuration

Append the following to the [Hello World configuration](../../getting-started.md) on a Linux host with ALSA.

```toml
[[audio-input]]
id = "mic"
device = "null"
format = "S16"
sample_rate = "48kHz"
channels = 1
```

| Name | Type | Required | Direct access default | Description |
|---|---|---|---|---|
| `id` | string | Yes | — | Input name |
| `device` | string | No | `"default"` | ALSA device name |
| `format` | string | No | `"F32"` | `"F32"` or `"S16"`, host byte order |
| `sample_rate` | frequency | No | `"48kHz"` | Positive sample rate |
| `channels` | integer | No | `1` | Capture supports mono only |

For [graph use](../signal/graph.md#configuration), connect `audio-input.mic.pcm_out`. An omitted graph format permits either supported PCM format.

## JS API

Replace `src/main.js` with the snippet below. Expect `S16 48000 true`. The last value checks that each mono frame contains one 16-bit sample.

```js
const mic = AudioInput.get("mic");
await mic.open();
try {
    const packet = await mic.read();
    console.log(mic.format, mic.sampleRateHz, packet.data.byteLength === packet.frames * 2);
} finally {
    await mic.close();
}
```

`AudioInput.get(id)` selects a handle synchronously. Its read-only settings are `format`, `sampleRateHz` and `channels`. Await `open()` before calling `read()`. Each packet includes `data` as [Bytes](../data/bytes.md), a numeric `frames` count and `discontinuity`. The first packet after overflow recovery has `discontinuity: true`. Reset any processing state that assumes consecutive samples.

### Lifecycle

Handles for the same ID and direction share a session within an instance. Only one transfer may be pending. `close()` interrupts a pending read and releases the device. It is safe to call again. Graphs and direct sessions across the runtime contend for the exact same `device` string, even across directions or IDs. ALSA aliases are separate lock keys.

## Errors

`ReferenceError` means the input ID is unknown. A rejected operation with `Error` can mean an unavailable device, repeated open, read before open or overlapping transfer. Check the device mode and close any other session or graph using the same name.

## See also

[Media](index.md) · [AudioOutput](audio-output.md)
