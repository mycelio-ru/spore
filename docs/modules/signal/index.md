# Signal processing

A signal graph connects a source, optional processors and consumers through channels. The graph controls their lifetimes. JavaScript starts the graph, reads published blocks and changes exposed processor settings.

In the [burst detector](../../guides/signal-processing.md), a SigMF file supplies complex samples. One channel carries them to a JavaScript consumer. To process a continuous signal in native code, bind an input port on a processor to the source channel and publish the processor's output on a separate channel.

| Task | Read |
|---|---|
| Replay a capture or select a SoapySDR device | [SignalDevice](device.md) |
| Connect ports, wait for completion and interpret blocks | [SignalGraph](graph.md) |
| Configure a native processor and adjust its variables | [SignalProcessor](processor.md) |
| Build a Rust filter or implement the C interface | [DSP plugins](plugin.md) |

Use `signal` to expose the three control APIs. Enable `channel` to send or receive blocks from JavaScript. Grant access to the relevant [channels](../messaging/channel.md) in strict mode. For direct PCM capture or playback, see [AudioInput](../media/audio-input.md) and [AudioOutput](../media/audio-output.md).
