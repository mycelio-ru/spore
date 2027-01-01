# Task

Build a request, register it once for each unit of work, then submit it to an [agent](agent.md). Registration and submission are synchronous. Model calls and tool execution run in the background.

```js
const clerk = Agent.get("clerk");
const request = Task.builder()
    .setMessage("Check the stock of A-17.")
    .setMetadata({orderId: "42"})
    .setPriority(1)
    .setLimits({maxSteps: 3, maxToolCalls: 1, timeoutMs: 30000})
    .build();
const task = clerk.tasks.create(request);
clerk.run(task);
await task.wait();
console.log(task.id, task.status, task.result?.message.content, task.error?.code);
```

## Registration

`build()` creates reusable parameters. Each `create(request)` assigns a fresh ID. Use `get(id)` or `find({filter})` on the following collections. A filter must return a boolean and operates on a snapshot. An unknown, hidden or unrelated ID throws `ReferenceError`.

| Collection | What `create` registers |
|---|---|
| `agent.contexts` | A [conversation](context.md) built with `Context.builder()` |
| `agent.tasks` | A task in a new conversation. Lookup also covers the owner's subtasks. |
| `context.tasks` | Another turn in this conversation |
| `task.subtasks` | A direct child in its own conversation with the same owner |

A draft has `status === "created"`, `ownerId`, `contextId`, `createdAt`, `priority`, `detached` and a copy of `metadata`. Children also have `parentId` and `parent`. Timestamps are Unix milliseconds. Spore assigns `executorId` on admission, `startedAt` at first execution and `finishedAt` on termination.

| Builder method | Contract |
|---|---|
| `setMessage(value)` | Required string or [message parts](../inference/llm.md#multimodal-input) |
| `setMetadata(object)` | Copy a JSON object |
| `setPriority(n)` | Signed 32-bit integer, default zero |
| `setDetached(true)` | Keep accepted work alive when the submitting instance exits, subject to [agent lifetime](agent.md#temporary-agents). Default `false`. |
| `setTools(ids)` | Narrow inherited tools. Use `[]` to disable them. |
| `setArtifacts(versions, target)` | Replace the [input versions](artifact.md#task-inputs). Supply the target only for remote transfer. |
| `setMemory(memory)` | Attach [scratch space or a private snapshot](memory.md#scratch-space) |
| `setApproval("always")` | Require a decision for each call in this tree |
| `setLimits(object)` | Reduce the inherited budget |
| `onBeforeRun(...)` and other callbacks | Register [task hooks](hooks.md#task-hooks) |

## Control execution

In strict mode get `view` to read or wait and `run` to register. Use grants on the owning agent for these commands.

| Command | Grant | Result |
|---|---|---|
| `agent.run(task)` | `run` | Return the same task, normally in `submitted`. Check for `rejected` and inspect `task.error.code`. |
| `task.delegate(target)` | `delegate` and [target grants](agent.md#delegation) | Submit a draft to another executor |
| `await task.pause()` | `manage` | Pause eligible work and free its slot |
| `await task.resume()` | `manage` | Queue a paused task again |
| `await task.send({message, callId})` | `send` | Answer an open question |
| `await approval.approve()` or `await approval.reject(reason)` | `approve` | Resolve a pending tool call |
| `await task.cancel()` | `manage` | Stop unfinished work and descendants. Check [remote cancellation](a2a.md#cancellation) separately. |

Do not resubmit a task. An invalid transition raises `TASK_INVALID_STATE`. At `working` the executor prepares a request, calls the model, processes tool calls in order and sends their results back until the model answers or a stop condition applies.

## Wait for a result

`await task.wait()` returns the same task at a pause, a decision point or a terminal state. `wait({timeout: 5000})` limits this wait to 5,000 milliseconds. Use a nonnegative integer. `TASK_WAIT_TIMEOUT` leaves the task running. You can wait again.

| Status | What to read or do |
|---|---|
| `completed` | `task.result.message`, `finishReason` and optional `json`. Look up the message by its ID in `task.messages`. |
| `paused`, `inputRequired`, `approvalRequired` | Resume or provide the decision, then wait again. No result or finish time yet. |
| `failed`, `rejected`, `expired` | Inspect `task.error`, a [SporeError](../index.md#sporeerror). A fatal error event can precede the final status. |
| `canceled` | Both `result` and `error` are undefined. Inspect the final status event for a cancellation code. |

Only success emits `final`. A `length` finish can preserve partial text. An incomplete structured answer or tool request cannot serve as the result.

## Input requests

Allow `request_input` in `agent.tools`. Both initiator and agent need `view` and `call` on this built-in. A question in plain text cannot open an input request. When the model calls the tool, inspect the latest event after `wait()`.

```js
if (task.status === "inputRequired") {
    const questions = task.events.find({filter: e => e.type === "inputRequired"});
    const {question, options, callId} = questions.at(-1).data;
    console.log(question, options);
    await task.send({message: "Warehouse 2", callId});
    await task.wait();
}
```

The event also includes `requestId`, `toolCallId` and `expiresAt`. Options are suggestions. Send a string or text parts. Include `callId` to avoid answering a later question by mistake. A stale ID fails with `TASK_INVALID_STATE`. Each question gets its own `input_timeout`. Expiration ends the task with `TASK_EXPIRED`. The next call in the same step may ask another question.

### Questions from children

Answer a delegated child's question on the root with `root.send({message, callId})`. Look for `sourceTaskId` and `sourceAgentId`. A direct answer to the child fails. The root handles its own question first and presents forwarded questions one at a time at step boundaries. Each deadline starts at the source. Cancellation or expiration removes that branch's question.

An unsubmitted root returns to `created` after the last answer. Wait on the child in this case. Directly run children handle their own input. Approvals always stay on the originating task.

### Automatic answers

List a different local or remote agent in `[[agent.agents]]` and set `[agent.input].handler` to its ID. Apply the [delegation grants](agent.md#delegation). The handler receives a subtask with a JSON question and optional options, for example `{"question":"Which warehouse?","options":["1","2"]}`. It cannot ask another question through `request_input`.

| Handler response | Outcome |
|---|---|
| `{"action":"answer","message":"2"}` | Submit the answer |
| `{"action":"cancel","reason":"Missing order"}` | Cancel the source branch with `INPUT_HANDLER_CANCELED` |
| Invalid output or handler failure | Cancel the source branch with `INPUT_HANDLER_FAILED` |

Read `data.code` on the terminal status event. The handler's own history holds the response. A manual answer can win while input is pending. Spore accepts the first decision and cancels redundant work. Queue time counts against the question deadline.

## Approvals

The following settings show the defaults. Enable any combination of [tool annotations](tool.md#filter-tools) to request approval on a match.

```toml
[agent.approval]
destructive = false
open_world = false
sensitive = false
expensive = false
timeout = "1h"
on_timeout = "reject"
```

A tool's `approval = "always"`, `setApproval("always")` on the task or a [beforeTool check](hooks.md#beforetool) can also require approval. Neither `"default"` nor `"never"` overrides other requirements. Spore combines reasons into one request per `callId`. A denial during checks prevents the request.

```js
if (task.status === "approvalRequired") {
    const [pending] = task.approvals.find({filter: a => a.status === "pending"});
    if (pending.tool === "check_stock" && pending.arguments.sku === "A-17") {
        await pending.approve();
    } else {
        await pending.reject("Outside this order");
    }
    await task.wait();
}
```

Use `task.approvals.get(id)` for a known request. Read `id`, `taskId`, `callId`, `tool`, immutable `arguments`, `reason`, `createdAt`, `expiresAt` and live `status` (`pending`, `approved`, `rejected`, `expired` or `canceled`). Match `approvalRequired` to `approvalGranted`, `approvalRejected` or `approvalExpired` by `approvalId` and `callId`.

Waiting releases both slots and stops active time. Approval rechecks access and arguments without repeating the model step, hooks or budget charge. Rejection or expiry returns `TOOL_ACCESS_DENIED` to the model. The only timeout action is `reject`. A repeated decision raises `TASK_INVALID_STATE`. Archived approvals are read-only. [Sensitive arguments](tool.md#sensitive-calls) stay out of storage.

## Limits

Merge these defaults with the [queue settings](agent.md#queue) in a single table.

```toml
[agent.limits]
max_steps = 32
max_tool_calls = 100
max_input_tokens = 49152
max_output_tokens = 16384
max_tokens = 65536
timeout = "5m"
input_timeout = "1h"
max_events = 10000
max_tool_result_size = "1MiB"
max_artifact_size = "10MiB"
max_storage_size = "256MiB"
```

Use camel case in `setLimits`, including `maxSteps`, `maxToolCalls`, `maxEvents`, `maxInputTokens`, `maxOutputTokens`, `maxTokens`, `timeoutMs`, `inputTimeoutMs`, `maxToolResultBytes` and `maxArtifactBytes`. Values are unsigned 32-bit integers. Steps and timeouts must be positive. Allow at least five events and 128 bytes per tool result. Raising an inherited limit or expanding tools triggers `AccessDeniedError` before registration. Queue settings and total artifact storage are configuration-only.

- `task.limits` shows effective limits. `task.remaining` reports `steps`, `toolCalls`, `tokens` and `timeMs`, accounting for ancestor time and token budgets.
- `task.usage` counts steps, tool calls and tokens. `task.usage.tree` includes descendants. Unknown `inputTokens`, `outputTokens` or `totalTokens` are `null` and incomplete reporting sets `incomplete`.
- Active time covers model and tool work. Queue time, pauses and input waits are excluded. `TIME_LIMIT` ends execution.
- Two events register the task. Spore reserves three for termination and space for an active local tool's outcome. If `emit` runs out of space, `STORAGE_LIMIT` fails the task, records `limitReached`, `error` and `status`, and cancels unfinished children. See [large results](artifact.md#large-results) for byte limits.

## Recovery

By default, tasks live in memory. Configure `[runtime.database]` for persistent history and supported resumable work. Optionally add a private checkpoint journal under a declared agent. Use exactly one writable volume or named database.

```toml
[agent.recovery]
volume = "state"
```

> [!WARNING]
> Use one writer and restrict direct access. A checkpoint can include input attachments, metadata, model context, results and parent events as early as registration. Public messages and final text can contain sensitive data.

On a volume, Spore atomically replaces task files under `recovery/`. A power loss can still lose the last write. For a database, set `database = "history"` in place of `volume`. Give the journal session permission to create `spore_agent_checkpoint` and read, change and delete records in a dedicated [database](../storage/database.md). Without system storage, each owner's checkpoint history must fit in memory. Synchronous writes can delay other tasks. Changing stores does not migrate history.

### Restart behavior

Use a stable initiator (an instance group with `max = 1`), compatible agent, model, hooks, tool schemas, limits and current grants. Spore checks configuration, not JS file contents. A journal can reject an unstable caller with `RECOVERY_INITIATOR_UNSUPPORTED`. A failed checkpoint raises `RECOVERY_WRITE_FAILED` and can prevent registration, execution or publication of a result.

| Last safe point | After restart |
|---|---|
| Directly registered draft | Retrieve it by ID and submit once |
| `submitted` or `paused` | Queued work returns to the executor. Resume paused work explicitly. |
| Waiting for input or approval | Reuse the pending ID and original deadline. Downtime counts toward the deadline. |
| Step with confirmed results | Continue from the first unprocessed call. Recorded results are reused. |
| Possibly dispatched tool without a result | Stop with `UNKNOWN_TOOL_RESULT` and `toolResultUnknown`. Check the external effect before retrying. |
| Interrupted model request in a resumable journal | Start a new request ID. The interrupted step remains charged. Downtime does not use active time. |
| Finished task | Read the saved result, error or cancellation. No new model call. |

A restored tree keeps parent links, delegated executors and pending questions. Find existing children by ID. Spore rechecks authority and available slots along the chain. An incompatible branch can leave the whole tree archived in the system database. A separate journal can report `RECOVERY_FAILED`. See [builder recovery](agent.md#restore-a-builder), [hook recovery](hooks.md#recovery), [MCP recovery](mcp.md#recovery) and [remote tasks](a2a.md#restart).

Local artifact references, hidden tool data and automatic input handling limit journal recovery. Use named source volumes for persistent inputs. A system database can restore a local input handler tied to the same question. A normal instance exit still cancels attached work. Explicit cancellation remains final.

### System database

Spore commits registration with the implicit conversation and first two events. Submission reserves capacity while it records the executor and `submitted`. The first `working` write holds a slot before any model call. Changes to waiting states and final results become visible after confirmation. Canceling a local branch records its unfinished descendants together. A failed cancellation transaction rolls back and the stopped tasks can show `failed` locally.

`DATABASE_WRITE_FAILED` indicates a failed write. A lost acknowledgement triggers reconciliation by operation ID. `DATABASE_OUTCOME_UNKNOWN` means a write may already have succeeded. Check stored state before repeating an operation. Local failure and database status can differ during reconciliation.

The system database takes precedence over old journal copies. Disabling it cannot make such a copy authoritative. Without a safe checkpoint, a running task with uncertain history stays archived. Use `get`, `find`, [events](event.md) and messages for inspection. Commands including `wait` and `send` on an archive return `TASK_NOT_FOUND`.

## Retention

```toml
[agent.tasks]
ttl = "24h"
max_count = 1000
```

Both settings are optional and positive. Use `ms`, `s`, `m`, `h` or `d`. Cleanup runs at restoration and roughly every second. It expires trees from their last completion, including downtime, then keeps the newest trees up to the owner's count across conversations. Each child counts, but the boundary tree stays intact. A tree with any unfinished task is exempt.

Cleanup can defer records needed by an open task, extraction or ongoing call. Expired tasks disappear from future history. Existing snapshots, contexts, saved notes and [artifact versions](artifact.md#retention) can survive removal. Cleanup failures are logged and retried.

## Diagnose a limit failure

| Error | What to inspect before retrying |
|---|---|
| `StepLimitError` (`STEP_LIMIT`) | Inspect repeated model steps and narrow the assignment. |
| `ToolCallLimitError` (`TOOL_CALL_LIMIT`) | Compare requested calls with `task.usage.toolCalls`. Check for repeated or denied calls. |
| `TokenLimitError` (`TOKEN_LIMIT`) | Check input, output and total usage across the tree. Trim prompts or tool results. |

For a budget failure, check which earlier calls already took effect. Increasing a limit for the next task can also increase provider cost.

## See also

[Agents](index.md) · [Events](event.md) · [Approval example](../../best-practices/agents.md) · [Error classes](../index.md#error-classes)
