# SignalProcessor

A processor is a named instance of a native DSP plugin. TOML supplies construction parameters. JavaScript can read and write variables exposed by the plugin while the processor is idle or running.

## Configuration

Build the [gain example](plugin.md#build-and-test-the-example) on Linux. For a configuration at the repository root, add this declaration to a project such as [Hello World](../../getting-started.md). Adjust the library path if your configuration lives elsewhere.

```toml
[[signal-processor]]
id = "filter"
path = "./target/debug/examples/libgain.so"
```

Both `id` and `path` are required strings. The optional `[signal-processor.params]` table defaults to empty. Its fields, units and allowed ranges depend on the plugin descriptor. Construction parameters and runtime variables can have the same name and different behavior.

For example, the [NFM plugin](../../../crates/nfm/src/plugin.rs) declares an integer `freq_hz` parameter with unit `Hz`. In TOML, supply `freq = "433.5MHz"` under `[signal-processor.params]`. Use `freq_hz` in JS. The gain example has no such parameter.

## JS API

The following example works without starting a graph. The gain plugin exposes a read/write `gain` variable initialized to 1. This prints `1` followed by `0.5`.

```js
const filter = SignalProcessor.get("filter");
console.log(await filter.get("gain"));
await filter.set("gain", 0.5);
console.log(await filter.get("gain"));
```

`SignalProcessor.get(id)` looks up the handle synchronously. `await processor.get(name)` reads a variable. `await processor.set(name, value)` completes once the plugin applies the change. Writes to one instance run in sequence.

| Declared type | JS input | JS result |
|---|---|---|
| Boolean | Boolean | Boolean |
| Signed 64-bit integer | In-range `bigint` or safe integer `number` | `bigint` |
| Double | Finite `number` | `number` |
| String | String without an embedded NUL | String |

After a processor stops, the next access constructs a fresh instance with its original parameters. Reapply temporary settings when restarting. For gain, a change between blocks takes effect when the next block reads the variable.

## Errors

`ReferenceError` indicates an unknown processor. Check the ID and library declaration. `TypeError` can indicate a non-string name, an unknown write target or incompatible scalar. Plugin rejections, unavailable variables and access or range failures can surface as `Error`. Check the descriptor and plugin diagnostic before retrying.

## See also

[Signal processing](index.md) · [Write a DSP plugin](plugin.md) · [Graph configuration](graph.md#configuration)
