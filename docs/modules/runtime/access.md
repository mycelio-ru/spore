# Access

Use `Access.current()` to identify who initiated a call and check whether an operation is allowed. A [capability](../index.md#capabilities) exposes an API to a JavaScript context. A grant authorizes an action on a specific resource.

## Configuration

This project allows a worker to receive from `jobs`. Save the example as `config.toml` and the [access check](#js-api) as `worker.js` beside it.

```toml
[logging]
level = "info"

[access]
mode = "strict"
audit = "denied"

[[channel]]
id = "jobs"
capacity = 1
publish = true

[[role]]
id = "reader"

[[role.channel]]
id = "jobs"
actions = ["recv"]

[[module]]
name = "worker"
entrypoint = "worker.js"

[[instance]]
id = "workers"
module = "worker"
roles = ["reader"]
```

Declare an `id` for each role and principal. Use `[[role.<kind>]]` for a reusable grant. Groups, agents, and principals combine their `roles` with direct grants such as `[[instance.access.channel]]`. A grant needs an existing resource ID and a nonempty `actions` array. Wildcard IDs are invalid. Principals can also carry `attributes`.

| Resource kind | Actions |
|---|---|
| `channel` | `send`, `recv`, `manage` |
| `volume` | `list`, `read`, `write` |
| `database` | `read`, `write`, `manage` |
| `metric` | `read`, `write` |
| `http-client` | `request` |
| `model` | `view`, `run` |
| `memory` | `read`, `write`, `delete`, `manage`, `clone` |
| `tool` | `view`, `call` |
| `agent` | `view`, `run`, `delegate`, `fork`, `manage`, `emit`, `send`, `approve`, `delete` |

## JS API

```js
const access = Access.current();
access.require("channel:jobs", "recv");
console.log("Can send", access.can("channel:jobs", "send"));
```

Run `spore serve`. Expect `Can send false`. The role grants only `recv`.

| Call | Result |
|---|---|
| `Access.current()` | A frozen snapshot with `initiator.id`, `caller.id`, and `executor.id` |
| `access.can(resource, action)` | A boolean policy decision |
| `access.require(resource, action)` | `undefined` on success, otherwise a synchronous exception |

Both checks take two required strings. Use `kind:id` as the resource and an action from the table. A successful check alone cannot tell you whether a file exists or a volume is writable.

In an instance, all three identities refer to the current run. An HTTP or WebSocket handler with configured clients preserves the authenticated principal across `await`. Without a client list, the initiator is anonymous. Avoid retaining one caller's private data for subsequent requests.

### Agent handles

Use `Access.current().can("agent:" + agent.id, "run")` to check a temporary agent. A fresh builder uses the creator's authority. Copies and forks also depend on the source agent. Spore checks the initiator before filtering task and context collections and rechecks access on handles, including saved results after disposal.

In strict mode, revoking `view` can reject a pending event read with `AccessDeniedError` and close an A2A stream. Revoking `run` can fail a queued task with `ACCESS_DENIED` at dispatch. A previously copied value such as `task.metadata` remains in JavaScript memory. Keep private copies separate across callers.

## Errors

- `TypeError` means the resource or action argument is invalid.
- In strict mode, a lookup can report `ReferenceError` when the resource is missing or hidden. An operation on an existing handle can still fail if permissions change.
- `AccessDeniedError` (`ACCESS_DENIED`) indicates a denied check or operation. In permissive mode, explicit checks still report denials even when ordinary operations proceed.

## See also

[Runtime](index.md) · [Global policy](../../config.md#access) · [Channel permissions](../messaging/channel.md#permissions)
