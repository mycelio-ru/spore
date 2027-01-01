# Agent and tool hooks

Use a check to decide whether an operation can start. Use an observer to record its outcome. Put required checks in the tool or agent configuration so a task cannot omit them.

## Configuration

Add this table to the [stock lookup tool](tool.md#configuration) and export the functions from `inventory.js`. For logging, allow `console` on the inventory module as well as the observer.

```toml
[tool.hooks]
before_tool = [{ module = "inventory", handler = "checkSku" }]
after_tool = [{ module = "inventory", handler = "recordStock", capabilities = ["console"] }]
```

```js
export function checkSku(call) {
    if (!call.arguments.sku.startsWith("A-")) return call.deny("Unsupported SKU");
    return call.allow();
}

export function recordStock(call) {
    console.log(call.tool.id, call.callId, call.outcome);
}
```

Each binding names a `module` and exported `handler`. Optional `capabilities` and `limits` must fit the module. Default APIs are permitted `console` and `bytes`. The default timeout is five seconds. Set `limits.execution_timeout` to shorten it. Spore validates exports at startup, running top-level module code as anonymous. Each check runs separately under the operation's permissions.

| Table | Hooks |
|---|---|
| `[tool.hooks]` | `before_tool`, `after_tool` |
| `[agent.task_hooks]` | Optional task bindings for run, pause, resume, cancel, step, model and tool phases |
| `[agent.hooks]` | Mandatory bindings for the same phases plus lifecycle, fork and delegation |

Snapshots are read-only and include `id`, `name`, `phase`, `timestamp`, `executionId`, `subject` and `metadata`. For checks, return `allow()` on the snapshot or `undefined` to continue. A denial, timeout, exception or invalid decision stops the chain. Checks run in order and cannot use `background = true`.

## Lifecycle

```toml
[agent.hooks]
before_start   = [{ module = "policy", handler = "checkAgent" }]
after_ready    = [{ module = "policy", handler = "report", capabilities = ["console"] }]
before_dispose = [{ module = "policy", handler = "report", capabilities = ["console"] }]
after_dispose  = [{ module = "policy", handler = "report", capabilities = ["console"] }]
```

- `beforeStart` runs once per agent. A denial on a declared agent aborts project startup before instances run. A temporary agent can queue tasks during startup. Denial rejects them with `AGENT_START_DENIED`. Dispose of the agent to release its slot.
- `afterReady` runs after admission. By default tasks wait for observers. A background observer only needs to enter the queue. An observer failure preserves admission.
- `beforeDispose` and `afterDispose` receive notifications around resource release. Neither can veto disposal. `dispose()` returns without waiting. Repeated disposal or `AGENT_BUSY` sends no notification.

Read `agent.id`, `agent.temporary`, `agent.parentId`, `model.id`, `ready` and `reason`. Reasons include `dispose`, `instanceExit` and `shutdown`. Declared agents use their own grants. Temporary agents use the intersection with the creator's grants.

## Forks

Set `before_fork` and `after_fork` on the parent. `fork()` returns a child immediately after the initial checks. Until `beforeFork` allows it, the child stays out of `parent.children` and cannot be a parent or template (`AGENT_NOT_READY`). Read `agent.id`, `child.id`, `model.id` and `toolCount`.

Success exposes the child, reports `result.id` to `afterFork` and starts lifecycle checks. Denial releases the reservation and reports `FORK_ACCESS_DENIED`. Disposal during the check can report `FORK_CANCELLED`. A builder copy skips fork hooks.

## Delegation

Set `before_delegate` and `after_delegate` on the owner. Check `agent.id`, `task.id` and `target.id` in `beforeDelegate`, before the executor's run checks. Denial fails the task with `DELEGATE_ACCESS_DENIED`. `afterDelegate` reports admission with `result.executorId`, denial or `DELEGATE_CANCELLED`. Wait on the task for the eventual answer.

## Task hooks

Move optional bindings into the agent's selection list. This example uses the exports above.

```toml
[agent.task_hooks]
before_tool = [{ module = "inventory", handler = "checkSku" }]
after_tool = [{ module = "inventory", handler = "recordStock", background = true, capabilities = ["console"] }]
```

```js
const request = Task.builder()
    .setMessage("Check the stock of A-17.")
    .onBeforeTool({module: "inventory", handler: "checkSku"})
    .onAfterTool({module: "inventory", handler: "recordStock"})
    .build();
```

The builder accepts only module and handler names. Functions, extra fields or duplicates in a phase produce `TypeError`. Each `create` checks the selection against the agent, raising `AccessDeniedError` before registration on mismatch. Children inherit selected hooks before their own, deduplicating inherited bindings. Forks and copies inherit their source's list. A fresh builder has none.

### Run

Use `before_run` and `after_run` or `onBeforeRun` and `onAfterRun`. At the first `working` transition `beforeRun` checks the agent, then the task. This uses active time. Denial gives `RUN_ACCESS_DENIED` before charging a step. Snapshots identify task, agent and model without exposing the prompt or result.

`afterRun` reports `status`, `usage`, `started`, `outcome` and any `error.code` after the terminal transition. Task observers precede agent observers. `wait()` can return before observers finish.

### Status changes

`on_pause`, `on_resume` and `on_cancel` correspond to `onPause`, `onResume` and `onCancel`. Match `eventId` to a status event. Read `previousStatus`, `status` and `usage`. Only actual task transitions count. Answering a question or resuming an agent queue does not trigger `onResume`.

These notifications always use the shared queue. Task observers precede agent observers. Cancellation queues `onCancel` before `afterRun` if execution started. Check the [journal](event.md) for a durable record.

### Steps

Use `before_step` and `after_step` or `onBeforeStep` and `onAfterStep`. Each `beforeStep` snapshot has `step` and `requestId`. Denial gives `STEP_ACCESS_DENIED` after charging the step but before preparing the request. A pending question or approval keeps the step open. Resumption finishes `afterTool` and then `afterStep` without another step check. On success inspect `result.final`.

### Model requests

Use `before_model` and `after_model` or `onBeforeModel` and `onAfterModel`. Inspect `step`, `requestId`, `stream`, `maxTokens`, `messageCount` and `toolCount`. Denial gives `MODEL_ACCESS_DENIED` before `modelStart` or transport work. On success `afterModel` reports `result.finishReason`, `result.toolCallCount` and `result.usage`. These hooks apply to agent requests only.

## beforeTool

Spore validates permissions and arguments first. Checks then run in tool, agent and task order. A direct JS call uses only tool checks. Built-ins use agent and task checks. Checks occupy a tool slot and consume its timeout. Read `tool.id`, `arguments`, `callId` and any `agent.id` and `task.id`. `executionId` is the task ID or the direct call ID.

Use `call.requestApproval(reason)` with a nonempty reason for an [approval](task.md#approvals). Later checks still run. A denial wins and returns `TOOL_ACCESS_DENIED`.

### Supply a result

`call.respond(result)` copies a JSON value, including `null`. Missing values and `undefined` cause `TypeError`. Subsequent checks must allow it or propose an equal value. Conflicts deny the call. Approval requirements still apply.

An accepted response skips the handler, charges one call and produces `outcome: "responded"`. For `request_input` the result must be a string and supplies the answer without an input event.

## afterTool

Observers run in task, agent and tool order after the slot is released. Each receives the original snapshot with `started`, `outcome` and applicable `result` or `error.code`. Outcomes include `success`, `responded`, `denied`, `error`, `canceled` and `unknown`. [Sensitive calls](tool.md#sensitive-calls) hide both arguments and results.

By default the caller waits for observers. Failures log warnings and leave the outcome unchanged. Background notifications share a queue of 64 handlers. Overflow can drop notifications. Shutdown waits up to five seconds for the queue. Avoid relying on observer delivery for a critical write.

## Recovery

Keep the same bindings, order, capabilities and limits when [restoring tasks](task.md#recovery). Spore checks configuration, but changing JS source alone may go undetected. Accepted delegation and run checks stay accepted. Waiting calls keep their IDs. An approved call rechecks access and arguments without repeating `beforeTool`. New transitions trigger new notifications. Old notifications are never replayed.

An interrupted check chain or lost `respond` value during approval can cause `RECOVERY_FAILED`. Spore cannot substitute a real side effect for the lost response. Restored agents undergo startup checks again.

## See also

[Agents](index.md) · [Instance startup hooks](../runtime/hooks.md) · [Tool approval](task.md#approvals)
