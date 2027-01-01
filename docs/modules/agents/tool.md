# Tool

A tool exposes a named operation and an input schema. Let the [agent](agent.md) select it, or call it from an instance when your code already knows the operation to run.

## Configuration

The [inventory example](../../../examples/projects/ai-agent/) declares a module export and a [schema file](../../../examples/projects/ai-agent/asset/check_stock.json) relative to the configuration directory.

```toml
[[tool]]
id = "check_stock"
description = "Return the quantity in stock for the given SKU."
module = "inventory"
handler = "checkStock"
input_schema = "asset/check_stock.json"
timeout = "30s"
max_concurrent = 4
approval = "default"
```

```js
const stock = new Map([["A-17", 37]]);

export function checkStock({ sku }) {
    return { sku, count: stock.get(sku) ?? 0 };
}
```

Choose a unique ID of 1–64 ASCII letters, digits, underscores or hyphens. Specify exactly one of `module`, `instance` or [`mcp`](mcp.md). Local targets require an exported `handler` and an external JSON Schema file. Spore compiles it offline at startup and supports internal `$ref` references.

The last three settings show their defaults. Use positive limits. All callers share the slots and queue time counts toward the timeout. No automatic retry follows dispatch. `description`, [hooks](hooks.md) and [approval rules](task.md#approvals) are optional.

Built-in names are reserved. Enable [`request_input`](task.md#input-requests), [artifact tools](artifact.md#built-in-tools) and [memory tools](memory.md#built-in-tools) in an agent's list without a separate declaration.

## Direct calls

For direct calls, include `"tool"` in the caller's capabilities and `tools = ["check_stock"]` in its `[[instance]]`. The list is required even with access checks off. In strict mode grant `view` for the definition and `call` for execution.

```js
const lookup = Tool.get("check_stock");
const definition = lookup.definition();
const result = await lookup.call({sku: "A-17"});
console.log(result.count); // 37
```

`get` is synchronous. Unknown or hidden IDs throw `ReferenceError`. Pass a local definition to [chat](../inference/llm.md) in `{tools: [definition]}`. Await a remote definition. When managing a chat yourself, your code must process the requested calls and return their results with the matching IDs.

`call(args)` snapshots the arguments, validates the schema before loading the module and returns a promise. Arguments and results must be JSON-compatible. Each module call gets a fresh JS context with the initiator's grants and any agent restrictions. By default it gets the module's permitted `console` and `bytes` APIs. Override `capabilities` within the module ceiling. The caller's direct tool list does not transfer.

## Running instance

Use `instance` to query state held by a running group with `min = max = 1`. Supply a schema for an empty object in this example. Omit `capabilities` because the running instance already has a JS context.

```toml
[[tool]]
id = "update_count"
instance = "inventory"
handler = "updateCount"
input_schema = "asset/empty.json"
```

```js
let count = 0;
export function updateCount() {
    return {count};
}

const updates = Channel.get("updates");
while (true) {
    await updates.recv();
    count++;
}
```

Call `await Tool.get("update_count").call({})` from a permitted caller. All tools targeting one instance execute serially. The main loop can run across a handler's `await`. The handler uses that instance's data and authority, so isolate users' state in your application.

An expired queued request is skipped. A handler that already started can finish after the caller times out, holding the queue until it finishes or the instance exits. Spore binds the call to the original run.

## Handler context

By default `context = []`. Select fields in `[[tool]]` to receive a read-only `ToolContext` as the second argument for the duration of a call. It stays outside the input schema. Returning the context itself fails. Check any values you copy into the response.

| Field | Handler API |
|---|---|
| `call_id` | `context.callId`, assigned by Spore |
| `remaining_ms` | `context.remainingMs()`, time left on the call |
| `agent_id`, `task_id`, `context_id` | `agentId`, `taskId`, `contextId` on the context |
| `emit` | `context.emit(type, data)` adds an event with `callId` and `data`. The initiator and executor need `emit`. |
| `read_artifact` | `await context.readArtifact(selector)` returns a byte copy |

Only the first two fields are available outside a task. An expired instance call can reject late operations with `TOOL_CANCELLED`.

### Read an artifact

With `context = ["read_artifact"]` and an input schema accepting `artifact`, `version` and optional `input`, export the following handler.

```js
export async function inspect(selector, context) {
    const bytes = await context.readArtifact(selector);
    return {size: bytes.byteLength};
}
```

Use `input: true` for [task inputs](artifact.md#task-inputs). The handler can select any accessible version in this scope. The initiator, executor and any serving instance need `view` on the task owner. Whole-volume access is unnecessary. A foreign selector such as `taskId` gives `TOOL_INVALID_ARGUMENTS`. Missing versions give `ARTIFACT_NOT_FOUND` and oversized reads give `ARTIFACT_TOO_LARGE`.

## Filter tools

Set annotations under the tool and permissions under the agent. These defaults allow access subject to lists and grants.

```toml
[tool.annotations]
read_only = false
destructive = true
open_world = true
sensitive = false
expensive = false

[agent.permissions]
read_only = false
allow_destructive = true
allow_open_world = true
```

A read-only tool cannot count as destructive. An agent with `read_only = true` can use only read-only tools. Disable `allow_destructive` or `allow_open_world` to exclude matching operations. The latter also excludes `request_input`. Forks and tasks can narrow the remaining set. Use `sensitive` and `expensive` as additional [approval conditions](task.md#approvals).

## Sensitive calls

Set `[tool.annotations].sensitive = true` to omit arguments and results from public call, approval and result events. IDs, the sensitive flag and outcome or error code remain. Viewing live approval arguments and reasons requires `approve`. Pre-call checks still see arguments. Observers receive neither arguments nor results. Handler event emission is disabled.

> [!WARNING]
> The model still receives the tool result. This setting cannot redact user messages, generated answers or application logs.

## Errors

Argument conversion can throw `TypeError`. A denied call, invalid input, timeout or handler failure can reject with `ToolError`. Inspect `details.toolId` and `details.callId`. A required approval outside a task gives `TOOL_ACCESS_DENIED`.

An unavailable instance or missing export gives `TOOL_UNAVAILABLE` before dispatch. A JS exception returns `TOOL_EXECUTION_FAILED` to the model without exception text. If execution may have occurred but Spore cannot confirm the result, check `UNKNOWN_TOOL_RESULT` and the [event journal](event.md) before repeating any side effect.

## See also

[Agents](index.md) · [Stock lookup project](../../guides/ai-agent.md) · [Tool checks](hooks.md#beforetool)
