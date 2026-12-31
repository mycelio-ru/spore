# Instance startup hooks

Use `before_start` to check a prerequisite and `after_ready` to observe a prepared instance. The ready notification runs after parsing the entry file but before executing it. Imports and application initialization can still fail.

## Configuration

Start with [Hello World](../../getting-started.md). Append these declarations to `config.toml`. The hook tables refer to the last declared instance group, `greeters`.

```toml
[[instance.hooks.before_start]]
module = "checks"
handler = "checkStart"

[[instance.hooks.after_ready]]
module = "checks"
handler = "reportReady"
capabilities = ["console"]
limits = { execution_timeout = "1s" }

[[module]]
name = "checks"
entrypoint = "checks.js"
```

| Field | Required | Default | Meaning |
|---|---|---|---|
| `module`, `handler` | Yes | — | Declared module and named function export |
| `capabilities` | No | Available subset of `console` and `bytes` | Select APIs within the hook module's capabilities |
| `limits` | No | Inherited from the hook module | If neither sets a timeout, the hook gets five seconds |
| `background` | No | `false` | Queue an after notification. Forbidden on before hooks. |

## JS API

Save these exports as `src/checks.js`. Avoid top-level side effects because Spore can evaluate handler modules during startup validation.

```js
export function checkStart(event) {
    if (event.instance.groupId !== "greeters") {
        return event.deny("Unexpected group");
    }
    return event.allow();
}

export function reportReady(event) {
    console.log("Ready", event.instance.groupId, event.instance.id);
}
```

Run `spore serve`. Look for `Ready greeters` followed by a run ID, then the greeting. Each callback receives its own immutable event snapshot in a fresh context with the group's permissions and no group variables.

| Callback | Argument | Result |
|---|---|---|
| `checkStart(event)` | `beforeStart` event, phase `before` | Return `event.allow()` or `undefined` to continue. Return `event.deny(reason)` to stop the launch. |
| `reportReady(event)` | `afterReady` event with group and run IDs | A notification. A failure is logged and startup continues. |

Handlers run in declaration order. Background notifications share a runtime queue of 64 entries. A full queue drops the new notification. Shutdown can skip pending notifications.

## Errors

A denial produces `HookDeniedError` (`HOOK_DENIED`). An exception, timeout, or unsupported return value in a before hook also stops the attempt. The group's [restart policy](instance.md#scheduling-and-restarts) determines whether to try again with a new run ID.

## See also

[Runtime](index.md) · [Access](access.md) · [Execution limits](../index.md#execution-limits)
