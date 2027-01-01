# SignalGraph

Start related devices and processors together. A graph binds ports to typed channels, negotiates compatible modes and reports how a run ended.

## Configuration

Use a unique string `id` and a nonempty `[signal-graph.ports]` table. Each key is a full port name in quotes so TOML preserves the dots. Each value is an existing channel ID.

```toml
[[channel]]
id = "iq"
capacity = 1
publish = true

[[signal-graph]]
id = "replay"

[signal-graph.ports]
"signal-device.recording.iq_out" = "iq"
```

Add the [recording declaration](device.md#sigmf-recording) for this example. The port implies a `signal` channel. Set `publish = true` for JS access.

| Port | Direction |
|---|---|
| `signal-device.<id>.iq_out` | I/Q from a recording or receiver |
| `signal-device.<id>.iq_in` | I/Q to a transmitter |
| `audio-input.<id>.pcm_out` | Mono PCM from [AudioInput](../media/audio-input.md) |
| `audio-output.<id>.pcm_in` | PCM to [AudioOutput](../media/audio-output.md) |
| `signal-processor.<id>.<name>` | Input or output specified by the [plugin](plugin.md) |

Every stream needs a source. Bind only compatible modes, including sample format, rate and channel count. Keep processor dependencies acyclic. A consumer input cannot bind to a [pipe source](../messaging/pipe.md). A graph can have at most one transmitter and cannot use the same radio for reception and transmission.

## JS API

`SignalGraph.get(id)` selects a graph synchronously. See the [complete read loop](../../guides/signal-processing.md#measure-each-block) for a finite recording.

| Call | Result |
|---|---|
| `await graph.start()` | Start the resources and return `undefined`. Starting an active receiver reuses its current run. Use [device PTT](device.md#half-duplex-operation) for a transmit graph. |
| `await graph.stop()` | Detach this graph's branches and stop resources when their last consumer leaves. Safe on an inactive graph. |
| `await graph.wait()` | Return `"eof"` for natural completion or `"stopped"` for an explicit stop. Reject on failure. |

### Generations

A wait tracks the latest successful run at the moment of the call. A restart cannot change that pending result. Get fresh [channel handles](../messaging/channel.md) after restarting. Handles acquired before the first successful start attach to the first generation.

Drain a blocking channel while the graph runs. Processors finish after the final input block. Buffered blocks remain readable after close until drained. An independent branch may survive another branch's failure. Any branch failure stops a transmit graph. Transmit EOF confirms driver acceptance only.

### Stream blocks

An I/Q or PCM `StreamBlock` received through `channel.recv()` carries the following metadata.

| Fields | Meaning |
|---|---|
| `format` | I/Q uses `CS8`, `CU8`, `CS16` or `CF32`. PCM uses `F32` or `S16`. |
| `channels`, `sampleRateHz` | Channel count and sample rate |
| `frames`, `position`, `generation` | Frame count per channel, starting frame and run identifier, all `bigint` |
| `discontinuity`, optional `lostFrames` | Gap indicator and known lost frame count |
| Optional `centerHz`, `timeNs` | I/Q center frequency and timestamp when supplied |
| Optional `zeroCode`, `fullScale` | Calibration when the scale is known |

`block.toUint8Array()` creates a copy. Interpret it according to the format and host byte order. Passing a block through a message retains its native buffer. Release references once processing finishes so the pool can reuse storage.

## Errors

`ReferenceError` indicates an unknown graph ID. A start or wait can reject with `Error`. Check port names, modes, device ownership and the reported resource diagnostics. Calling `wait()` before a successful start fails. After a receive loop catches `ChannelClosedError` (`CHANNEL_CLOSED`), await the graph result to detect failures instead of assuming EOF.

## See also

[Signal processing](index.md) · [SignalProcessor](processor.md) · [Channel lifecycle](../messaging/channel.md)
