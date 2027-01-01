# Event

Use the task journal to see what the model requested, what the tool returned and why execution stopped. Spore records events even without a subscriber. For a working example see the [stock lookup guide](../../guides/ai-agent.md).

## Inspect history

The first two events are the `created` status and the input `message`. Events and their data are read-only. This example needs `view`, `run`, `emit` and `manage` on the agent.

```js
const clerk = Agent.get("clerk");
const task = clerk.tasks.create(Task.builder().setMessage("Check A-17.").build());
const [start, input] = task.events.find();
const message = task.messages.get(input.data.message.id);
console.log(message.content);

const stream = task.events.subscribe({after: start.id});
task.emit("progress", {percent: 45});
await task.cancel();
for await (const event of stream) {
    console.log(event.type); // message, progress, status
}
```

Both `task.events` and `task.messages` provide synchronous `get(id)` and `find({filter})`. Messages have their own IDs. Intermediate tool and model exchanges can appear in the journal without becoming public messages. Use `task.emit(type, data)` for custom JSON data. An empty name, reserved event type or write after completion raises `TypeError`.

| Events | How to correlate them |
|---|---|
| `modelStart` and `usage` | Match `requestId`. Read `modelId`, `durationMs` and token counts. Unknown values can be `null`. |
| `toolCall` and `toolResult` | Match Spore's `callId`. `toolCallId` identifies the provider call. |
| `toolResultUnknown` | Check tool name, IDs and attempt before retrying. The event omits arguments. |
| `inputRequired` and `approvalRequired` | Keep `callId` and the relevant [decision ID](task.md#approvals). |
| `final`, `error` and `status` | Inspect [task status](task.md#wait-for-a-result) before using an answer. |

With the `message` capability, `event.toMessage()` creates a [channel message](../messaging/message.md). With `codec`, decode `Codec.unmarshal(envelope.getField("meta"))` and the `data` field. Each attachment has its own field named by `part.field`.

## Subscriptions

- `for await` over `task.events` or `task.events.subscribe()` starts at the beginning for the handle from `create`. A handle from `get` or `find` waits for new events.
- Pass `{after: last.id}` to start immediately after a journal event. A foreign, hidden or missing ID raises `ReferenceError`. For an archived task, supply `after` to read saved public events up to the next wait or end of history. An archive subscription without a cursor closes immediately.
- Each reader has its own position. `break` closes only that subscription. A pause ends the stream after its status. An input or approval request ends it after the decision event. Subscribe again with the last journal ID after continuing. A terminal task closes its stream automatically.

## Streaming

Enable `stream = true` on the [chat model](../inference/llm.md) and subscribe before submission to capture text from the first request.

```js
const agent = Agent.get("clerk");
const task = agent.tasks.create(Task.builder().setMessage("Check A-17.").build());
const events = task.events.subscribe();
agent.run(task);
let lastId;
try {
    for await (const event of events) {
        if (event.type === "delta") {
            console.log(event.data.requestId, event.data.text);
        } else {
            lastId = event.id;
        }
    }
} catch (error) {
    if (error.code !== "EVENT_STREAM_OVERFLOW") throw error;
    for await (const event of task.events.subscribe(lastId ? {after: lastId} : {})) {
        if (event.type !== "delta") lastId = event.id;
    }
}
await task.wait();
if (task.status === "completed") console.log(task.result.message.content);
```

`delta` events are live fragments grouped by `data.requestId`. They consume no journal slots, have no replay cursor and cannot be retrieved by `get` or `find`. Read the final answer from `task.result`. An interrupted stream can leave partial text on screen.

Spore buffers up to 64 fragments per task while readers are subscribed. If a reader falls further behind, its next read fails with `EVENT_STREAM_OVERFLOW`. Resume journal events from the last saved ID or wait for completion. Other readers continue unaffected.

## See also

[Agents](index.md) · [Task outcomes](task.md#wait-for-a-result) · [Monitoring](../../operations/monitoring.md)
