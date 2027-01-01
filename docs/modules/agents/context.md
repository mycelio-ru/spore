# Context

A context groups tasks into a conversation. Use `agent.tasks.create(request)` for an independent question. Use `context.tasks.create(request)` to let later turns refer to earlier answers.

```js
const clerk = Agent.get("clerk");
const conversation = clerk.contexts.create(Context.builder().setConcurrency("sequential").build());
for (const question of ["How many units of A-17 are left?", "Would that fill an order for 10?"]) {
    const task = conversation.tasks.create(Task.builder().setMessage(question).build());
    clerk.run(task);
    await task.wait();
    if (task.status !== "completed") break;
    console.log(task.result.message.content);
}
```

## Concurrency

`Context.builder().build()` uses `[agent.context].concurrency`. Read `context.concurrency` to check the selected mode. This policy applies across all executors for the conversation.

| Mode | Admission rule |
|---|---|
| `sequential` (default) | Run in submission order. A pause or outstanding question blocks later turns. |
| `parallel` | Admit several turns as [queue slots](agent.md#queue) become available. |
| `reject` | Reject with `CONTEXT_BUSY` if another accepted turn is unfinished. Drafts do not block admission. |

## Context window

```toml
[agent.context]
concurrency = "sequential"
max_tokens = 8192
reserve_tokens = 1639
strategy = "truncate"
compact_threshold = 0.8
compact_target = 0.5
```

At the first transition to `working`, Spore captures successful turns in completion order. This snapshot survives a pause. A delegated executor starts without the owner's earlier turns. Spore checks current tool permissions and remaining budget when preparing the request.

The capacity defaults to the model's `max_context_tokens` or 8,192. An explicit capacity cannot exceed a known model limit. Reserve a positive amount below capacity for the answer. The default is 20% rounded up, leaving 6,553 input tokens in this example.

`truncate` drops older unpinned messages when input reaches the threshold, keeping calls together with their results. It aims for the target fraction of the input budget and preserves the task journal. Use `0 < compact_target < compact_threshold <= 1`. With `error`, Spore keeps the full request and fails with `CONTEXT_OVERFLOW` if it exceeds the budget.

Before the first request `task.window` is `undefined`. Later it provides a read-only snapshot of `capacity`, `reserved`, `used`, `remaining` and `estimated`. Agents support `auto` and `estimate` token counting. Estimates include attachments and schemas.

## Persistence

By default Spore keeps conversations in memory for the original initiator and agent. Dropping a JS handle leaves the record intact. With `[runtime.database]`, creating an explicit context persists it even before the first turn. Use `agent.contexts.get(id)` or `agent.contexts.find({filter})` after a restart. A stable group with `max = 1` or the same authenticated HTTP principal can reopen its records. Anonymous requests have isolated temporary contexts.

Persisted properties and collection lookups recheck ownership and access on each read. Save a value locally if you need a snapshot. Mutating a copy of `task.metadata` leaves the stored record unchanged. Revoked access can cause `ACCESS_DENIED` and a missing record can cause `TASK_NOT_FOUND`. The [event history](event.md) includes events waiting for storage in this process.

See [task recovery](task.md#recovery) to distinguish readable history from work that can continue.

## See also

[Agents](index.md) · [Agent queue](agent.md#queue) · [Task history](event.md#inspect-history)
