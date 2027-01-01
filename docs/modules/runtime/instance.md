# Instance

Use `Instance` to read group variables and check for a stop request. A group can start several instances of one module. Each run has its own JavaScript context and runtime ID.

## Configuration

Save this as `config.toml` and the [JavaScript below](#js-api) as `worker.js` beside it.

```toml
[logging]
level = "info"

[[module]]
name = "worker"
entrypoint = "worker.js"

[[instance]]
id = "workers"
module = "worker"

[[instance.vars]]
queue = "jobs"

[[instance.scheduler]]
min = 2
max = 2

[instance.scheduler.restart]
policy = "on_failure"
delay = "1s"
max_retries = 3
```

| Field | Required | Meaning |
|---|---|---|
| `module.name` | Yes | Name referenced by groups and handlers |
| `module.entrypoint` | Yes | Nonempty file path relative to [module_dir](../../config.md#paths) |
| `instance.id` | Yes | Unique group ID, unchanged across restarts |
| `instance.module` | Yes | Name of a declared module |
| `instance.vars` | No | Tables of group variables. Multiple tables merge. Duplicate keys fail validation. |
| `instance.scheduler` | No | At most one table. Omitting it starts one instance with a maximum of one. |
| `instance.roles`, `instance.access` | No | [Roles and direct grants](access.md) |
| `instance.tools` | No | Unique IDs of declared tools. Requires the `tool` capability. |
| `instance.hooks` | No | [Startup handlers](hooks.md) |

Modules and groups can both specify [JS capabilities and limits](../index.md#capabilities) and [metrics bindings](metric.md#resource-metrics).

### Scheduling and restarts

When you specify `[[instance.scheduler]]`, supply both `min` and `max`. The bounds are `0 ≤ min ≤ max`. Spore starts `min` instances. Increasing `max` alone does not cause automatic scale-up.

| Restart field | Default | Effect |
|---|---|---|
| `policy` | `"on_failure"` | Retry failed runs. `"never"` disables retries. `"always"` also repeats successful runs. |
| `delay` | `"1s"` | Wait between an exit and the next attempt |
| `max_retries` | `3` | Retry budget per initial launch. Set to zero for a single attempt. |

Even `always` uses the retry budget. Explicit stops do not schedule retries. A restart gets a fresh context and a new ID. Shared queues keep their contents and closed state.

## JS API

```js
const queue = Instance.getVar("queue");
if (Instance.isRunning()) {
    console.log("Reading from", queue);
}
```

Run `spore serve`. Both instances log `Reading from jobs` and exit. This example only prints the variable. To connect it to a real queue, see [Channel](../messaging/channel.md).

### Instance.getVar(name)

`Instance.getVar(name: string): unknown` reads a variable in the current group.

| Name | Type | Required | Default | Description |
|---|---|---|---|---|
| `name` | string | Yes | — | Key in `[[instance.vars]]` |

Returns the JavaScript value or `undefined` for an absent key. Arrays and tables become arrays and objects. Dates and times become strings. Read nested properties from the returned object.

### Instance.isRunning()

`Instance.isRunning(): boolean` takes no arguments. It returns `false` after a stop request reaches the instance. Check it between work units. A tight synchronous loop can delay delivery of the request.

## Errors

A missing variable returns `undefined`. Validate required application settings before doing work. If `Instance` itself raises `ReferenceError`, check the `instance` capability. An uncaught startup error can trigger a retry.

## See also

[Runtime](index.md) · [Scheduling](../../engine.md#scheduling) · [Hello World](../../getting-started.md)
