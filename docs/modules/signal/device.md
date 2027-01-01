# SignalDevice

A device connects a graph to a recording or a radio. Use an offline recording to test sample processing with repeatable input before connecting hardware.

## Configuration

Each `[[signal-device]]` requires a unique string `id` and a `backend`. The backend interprets the `[signal-device.options]` table.

### SigMF recording

The [burst detector](../../guides/signal-processing.md) uses this source.

```toml
[[signal-device]]
id = "recording"
backend = "sigmf"

[signal-device.options]
path = "./asset/burst.sigmf-meta"
block_frames = 4
```

| Option | Type | Required | Default | Description |
|---|---|---|---|---|
| `path` | string | Yes | — | Metadata path relative to the configuration directory. The sibling file with extension `.sigmf-data` contains the samples. |
| `block_frames` | integer | No | `4096` | Between 1 and 4,096. The last block may be shorter. |
| `zero_code` | number | With `full_scale` | Unspecified | Finite code representing zero |
| `full_scale` | number | With `zero_code` | Unspecified | Positive finite scale |

Use single-channel SigMF 1.x with one capture starting at sample zero, a positive sample rate and contiguous data. Include an `annotations` array, which may be empty. Supported types are `ci8` (signed I/Q) and `cu8` (unsigned I/Q). Each pair needs two bytes. Omit alternative datasets, offsets, headers, trailing bytes and mandatory extensions. The recording supplies only `signal-device.recording.iq_out`.

### SoapySDR

```toml
[[signal-device]]
id = "radio"
backend = "soapy"

[signal-device.options]
driver = "rtlsdr"
```

Spore passes the options to the installed driver. Option values may be strings, integers, finite floating-point values or booleans. Use the actual driver name and a device that supports the graph's negotiated sample mode.

## JS API

`SignalDevice.get(id)` selects a configured device synchronously. The file backend uses its recorded settings. For a live receiver, call `await device.setCenterFrequency(hz)` before starting the [graph](graph.md). Use a finite nonnegative number in hertz. The hardware opens when the graph starts. Read `block.centerHz` for the reported center frequency when available.

To retune, stop every graph using the device, set the new frequency, restart the graphs and acquire fresh channel handles. Changing a processor's in-band setting is a separate [processor operation](processor.md#js-api).

### Half-duplex operation

A transmit-capable device uses `iq_in`. `await device.ptt(graphId, hz)` starts its transmit graph with a positive finite frequency in hertz. Transmission begins when the driver receives the first block. The call can suspend one running receive graph on the device. It rejects if multiple receive graphs are active or transmission is already in progress.

`await device.ptt(null)` releases transmission and restores the previous receiver if applicable. Stopping the transmit graph, instance exit, EOF or failure also releases it. Stopping the suspended receiver cancels its return. The original receive wait resolves to `"stopped"`. A resumed graph starts a new generation.

## Errors

An unknown ID throws `ReferenceError`. Use a string ID and numeric frequency to avoid `TypeError`. Device operations can reject with `Error` for a busy device, an invalid frequency, an unsupported recording operation or a driver failure. If startup fails, check the recording pair or driver, negotiated mode and other active graphs.

## See also

[Signal processing](index.md) · [Graph ports](graph.md#configuration) · [Replay a recording](../../guides/signal-processing.md)
