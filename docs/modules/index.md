# Built-in APIs

Spore registers built-in objects in the JavaScript context. For example, call `Instance.getVar("count")` directly. Use `import` for your own JavaScript helpers.

## Find an API

| Task | Entry points |
|---|---|
| [Run an instance](runtime/index.md) | [Instance](runtime/instance.md), [console](runtime/console.md), [startup hooks](runtime/hooks.md) |
| Check an action or record progress | [Access](runtime/access.md), [Metric](runtime/metric.md) |
| [Exchange data](messaging/index.md) | [Channel](messaging/channel.md), [Message](messaging/message.md), [pipe routes](messaging/pipe.md) |

The following links lead to the existing reference in Russian while these sections move to individual pages.

| Task | Entry points |
|---|---|
| Convert data | [Bytes](../api.md#bytes), [Codec](../api.md#codec), [Tensor](../api.md#tensor) |
| Store data | [Volume and File](../api.md#volume-и-file), [Database and DatabaseValue](../api.md#database) |
| Handle network traffic | [HTTP handlers, HttpClient and WebSocketSession](../api.md#http-и-websocket) |
| Process media | [Grabber and Recorder](../api.md#grabber-и-recorder), [Image and Canvas](../api.md#image-и-canvas), [AudioInput and AudioOutput](../api.md#audioinput-и-audiooutput) |
| Process signals | [SignalDevice, SignalGraph and SignalProcessor](../api.md#signalgraph-и-signalprocessor) |
| Run inference | [Model](../api.md#model) |
| Run agents | [Agent](../api.md#agent), [Context and Task](../api.md#context-и-task), [Event](../api.md#события-задачи), [Tool](../api.md#tool), [Memory and MemoryEntry](../api.md#memory) |
| Handle runtime errors | [SporeError and subclasses](../api.md#sporeerror) |

## Capabilities

Omit `capabilities` to enable all built-in APIs for a module. Set an explicit list in `[module.js]` to limit what its code and imports can access. An instance group inherits the list and may narrow it in `[instance.js]`. Unknown names or an attempt to expand the list fail configuration loading.

In [Hello World](../getting-started.md), insert this table immediately after the module entry point.

```toml
[module.js]
capabilities = ["instance", "console"]
```

The greeting still works. A reference to `Channel` in this context would now throw `ReferenceError`. An empty list disables built-ins, including `Access`. With a nonempty selection, Spore provides `Access` and the base error types automatically.

| Capability names | Additional capabilities enabled |
|---|---|
| `channel` | `message` |
| `message` | `image`, `bytes` |
| `canvas`, `media` | `image` |
| `image`, `model` | `tensor` |
| `codec`, `database`, `http_client`, `websocket`, `audio` | `bytes` |
| `console`, `instance`, `metric`, `bytes`, `tensor`, `volume`, `signal`, `memory`, `agent`, `tool` | None |

Dependencies apply transitively. `channel` makes `Message` available, but you still need `codec` to call `Codec.marshal`. A [resource permission](runtime/access.md) determines whether a caller can act on a named resource.

## Execution limits

Set these fields in `[module.js.limits]`. A group can lower inherited limits in `[instance.js.limits]`. Omitted values inherit the parent's limit, if any.

| Field | What it bounds |
|---|---|
| `max_call_depth` | Nested calls, subject to engine limits |
| `max_pending_operations` | Outstanding native operations |
| `max_timers` | Active timers |
| `max_imports` | Imports that load modules outside the cache |
| `max_source_size` | Combined size of the entry point and loaded JS and JSON files, such as `"1MiB"` |
| `execution_timeout` | Duration of the entire run, such as `"30s"` |

Use positive counts, except that `max_imports = 0` disables new imports. Leave the timeout unset at both levels for an indefinitely running instance. A synchronous loop can delay timeout handling. See [execution and scheduling](../engine.md).
