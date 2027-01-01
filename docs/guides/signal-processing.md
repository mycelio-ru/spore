# Detect a burst in a recording

[Example project](../../examples/projects/signal-processing/)

Find a short burst in a synthetic SigMF recording. You only need Spore. All samples come from the project directory, so no receiver or DSP plugin is needed.

## Inspect the recording

Open `examples/projects/signal-processing/`. The [metadata](../../examples/projects/signal-processing/asset/burst.sigmf-meta) describes 12 complex samples at 48 kHz. Each frame in the [data file](../../examples/projects/signal-processing/asset/burst.sigmf-data) holds two signed bytes, one in-phase component (I) and one quadrature component (Q).

| Frame positions | I/Q pairs | Mean squared magnitude |
|---|---|---|
| 0–3 | Four `(0, 0)` pairs | 0 |
| 4–7 | `(64, 0)`, `(0, 64)`, `(-64, 0)`, `(0, -64)` | 4,096 |
| 8–11 | Four `(0, 0)` pairs | 0 |

The annotation in the metadata tells you where to expect the burst. The detector computes the answer from the sample bytes.

## Bind the recording to a channel

In `config.toml`, the device reads four frames at a time. The graph connects its output to the published `iq` channel. The capacity counts blocks, so a single queued item holds four frames here.

```toml
[logging]
level = "info"

[runtime]
module_dir = "./src"

[[signal-device]]
id = "recording"
backend = "sigmf"

[signal-device.options]
path = "./asset/burst.sigmf-meta"
block_frames = 4

[[channel]]
id = "iq"
type = "signal"
capacity = 1
publish = true

[[signal-graph]]
id = "replay"

[signal-graph.ports]
"signal-device.recording.iq_out" = "iq"

[[module]]
name = "detect"
entrypoint = "main.js"

[[instance]]
id = "analysis"
module = "detect"
```

## Measure each block

`src/main.js` starts the graph and drains the channel. Waiting for the graph to finish before reading would leave the source blocked on the one-slot queue.

```js
const graph = SignalGraph.get("replay");
const iq = Channel.get("iq");
await graph.start();
let total = 0n;
try {
    while (true) {
        let block;
        try {
            block = await iq.recv();
        } catch (error) {
            if (!(error instanceof ChannelClosedError)) throw error;
            break;
        }
        if (block.format !== "CS8") throw Error("Expected signed 8-bit I/Q");
        const samples = new Int8Array(block.toUint8Array().buffer);
        let power = 0;
        for (let i = 0; i < samples.length; i += 2) {
            power += samples[i] ** 2 + samples[i + 1] ** 2;
        }
        if (power / Number(block.frames) > 1024) {
            console.log("Burst at frame", block.position.toString());
        }
        total += block.frames;
    }
    console.log(await graph.wait(), total.toString(), "frames");
} finally {
    await graph.stop();
}
```

`toUint8Array()` copies the bytes. The `Int8Array` view interprets them as signed values. Each pair contributes `I² + Q²`. Dividing the sum by the frame count gives the block mean in squared sample units. The example uses a threshold of 1,024 for this specific recording.

The position and frame count are `bigint` values. Convert the small block length to a number for division and keep the total as a `bigint`. A closed queue ends the receive loop. `graph.wait()` then distinguishes a complete recording from an interrupted or failed run.

## Check the result

Run the following command from the project directory.

```sh
spore serve
```

Expect two log messages.

```text
Burst at frame 4
eof 12 frames
```

Press Ctrl+C. To check the effect of block size, change `block_frames` to `2` and run again. Expect detections at frames 4 and 6 with the same total. This detector reports the start of each block above the threshold. It does not locate a transition within a block.

See [signal graphs](../modules/signal/graph.md) for shutdown and restart behavior and [processors](../modules/signal/processor.md) for native processing.
