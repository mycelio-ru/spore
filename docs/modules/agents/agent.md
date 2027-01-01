# Agent

Use a declared agent when several instances need the same queue. Use a temporary agent to isolate work for one instance. Both expose the same task and context collections.

## Configuration

This fragment comes from the [stock lookup project](../../../examples/projects/ai-agent/config.toml). It requires the `assistant` [chat model](../inference/llm.md#configuration) and the `check_stock` [tool](tool.md).

```toml
[[agent]]
id = "clerk"
model = "assistant"
instruction = "Use check_stock once for the requested SKU. Reply with the count only."
tools = ["check_stock"]

[[agent.access.model]]
id = "assistant"
actions = ["run"]

[[agent.access.tool]]
id = "check_stock"
actions = ["view", "call"]
```

- Give each agent a unique nonempty ID without `*`. Optional `name` and `description` appear in the [A2A card](a2a.md#publish-an-agent). For a remote agent use `[agent.a2a]` instead of the local model and instruction.
- A local agent requires a nonempty instruction and an `openai-chat` model with `run` access. Enable tool support on the model if you supply tools. Tool IDs must be unique. With [memory](memory.md), omitting `tools` enables built-in readers. Set `tools = []` to disable all tools.
- Use `roles` and `access` to grant permissions. In strict mode both the initiator and the agent need `view` and `call` on each tool. The initiating instance needs `view` and `run` on the agent.
- Configure [history](context.md), [task limits and storage](task.md#limits), [tool permissions](tool.md#filter-tools), [approvals](task.md#approvals), [hooks](hooks.md) and [artifacts](artifact.md) under the same declaration.

## Look up an agent

```js
const clerk = Agent.get("clerk");
const available = clerk.find({filter: a => a.tools.includes("check_stock")});
console.log(clerk.id, clerk.model, available.length);
```

With the `agent` capability, `Agent.get(id)` returns the shared agent synchronously. An unknown or hidden ID throws `ReferenceError`. Reading the description requires `view` even when you have `run`. Inspect `id`, `description`, `model`, `instruction` and `tools`. `agent.tools` lists effective tool IDs in declaration order. The instance's `tools` list controls [direct calls](tool.md#direct-calls).

`agent.find()` returns all visible declared agents, including itself. The optional filter sees only visible entries and must return a boolean. Neither lookup starts a task. Declaring even one agent keeps Spore running until shutdown, including when its queue is empty.

## Queue

```toml
[agent.limits]
max_concurrent_tasks = 8
max_queue_size = 100
queue_overflow = "reject"
```

These are the defaults. Both counts must be positive 32-bit integers. The only overflow policy is `reject`. A full queue rejects a new task with `QUEUE_FULL`. All `submitted` tasks count, including turns blocked by [context ordering](context.md#concurrency). Resuming a task or answering a question can temporarily put the queue over its limit.

Spore picks the highest priority ready task. Each 30 seconds in the queue adds one point without changing `task.priority`. Ties favor the earliest arrival. Running work keeps its slot until it yields or ends. Pauses and input or approval waits free a slot.

Read `agent.stats` with `view` for a snapshot of `running`, `queued`, `paused`, `waiting` and `available`. The following commands require `manage`.

| Command | Effect |
|---|---|
| `await agent.pause()` | Stop dispatching work. New submissions still enter the queue and `available` is zero. |
| `await agent.resume()` | Dispatch again. Individually paused tasks stay paused. |
| `await agent.drain()` | Permanently close admission with `AGENT_DRAINING` and wait for accepted work to finish. Resume, answer or cancel blocked tasks so the promise can settle. |

## Temporary agents

```js
const helper = Agent.builder().setModel("assistant").build();
const task = helper.tasks.create(Task.builder().setMessage("What is 6 times 7?").build());
helper.run(task);
await task.wait();
console.log(task.status, task.result?.message.content);
await helper.dispose();
```

A fresh builder needs a model. It starts without tools or an instruction. In strict mode grant the creating instance `run` on the model. For `setTools(ids)` grant `view` and `call` and list local tools in `[[instance]].tools`. Built-ins like `request_input` need grants but can be omitted from that local list.

Temporary agents have separate queues and histories. Only their creator can control them. They stay out of `Agent.get` and `find`. The runtime allows 32 at once by default. Set `[runtime].max_temporary_agents` to zero to disable creation. Anonymous callers cannot create them.

### Copies and children

```js
const owner = Agent.get("clerk");
const copy = Agent.builder().from(owner).setInstruction("Review the count.").build();
const child = owner.fork(copy);
console.log(child.parent.id, owner.children.get(child.id).id);
await child.dispose();
await copy.dispose();
```

- `from(source)` makes an independent copy. Use `setInstruction(text)`, `setModel(id)` and `setTools(ids)` to customize it. Tools can only be narrowed. Changing the model requires `run` for both identities and a compatible window and tool set.
- `owner.fork()` creates a child with a new ID. Pass `{instruction, model, tools}` for overrides or an agent as a template. A template supplies its model, instruction and the intersection of both tool lists in template order. The parent supplies permissions, limits, context settings and the lifetime bound.
- `parent.children.get(id)` and `parent.children.find({filter})` show direct children for this initiator after [fork checks](hooks.md#forks). A declared source requires `view` and `fork` for creation and `manage` for disposal. Task grants follow the source.
- `setId(id)` reserves an independent agent's ID until runtime shutdown, even after disposal. Empty names, `*` and the `temporary-` prefix are reserved. Reuse fails with `AGENT_ID_IN_USE`. Omit the ID for repeated short-lived work.
- `dispose()` rejects with `AGENT_BUSY` while children or unfinished tasks exist, including drafts. Finished task handles keep their results and events. With the system database, creation records the agent version and disposal waits for `disposed_at`. A failed disposal write leaves the agent registered.

When an instance exits, Spore releases its independent agents and their descendants, canceling even detached tasks. A child of a declared agent can survive the instance while it has accepted detached work. An unsubmitted draft cannot keep it alive.

## Restore a builder

Use a stable instance group with `max = 1` and the same explicit ID, settings and source of authority at each start. With [system storage](context.md#persistence), `build()` restores eligible unfinished tasks and required children. A declared root restores its children at startup. Look up `owner.children.get(task.executorId)` instead of forking again. Incompatible versions, lost permissions or insufficient temporary slots can leave a tree archived.

For a separate [recovery journal](task.md#recovery), use the last of `setRecoveryVolume(id)` and `setRecoveryDatabase(id)`.

```js
const helper = Agent.builder().setId("helper").setModel("assistant")
    .setRecoveryVolume("journal").build();
const pending = helper.tasks.find({filter: t => t.status === "inputRequired"});
```

Grant `volume` with `list`, `read`, `write` or `database` with `read`, `write`, `manage`. Direct storage access exposes other records in that store. The journal key includes the instance group, agent ID and source, so changing `from()` selects another journal. A missing ID gives `TypeError`, a multi-instance group gives `RECOVERY_INITIATOR_UNSUPPORTED` and missing access gives `AccessDeniedError`. Automatic input handlers are unsupported in this mode. A read-only volume gives `RECOVERY_WRITE_FAILED`. After repairing a corrupt journal (`RECOVERY_FAILED`), retry the build.

## Delegation

Add a declared target to the owner and grant the owner `delegate` on that target.

```toml
[[agent.agents]]
id = "accountant"

[[agent.access.agent]]
id = "accountant"
actions = ["delegate"]
```

```js
const owner = Agent.get("coordinator");
const task = owner.tasks.create(Task.builder().setMessage("Check the total for order 42.").build());
task.delegate(Agent.get("accountant"));
await task.wait();
console.log(task.ownerId, task.executorId, task.status);
```

The initiator needs `view` and `run` on both agents and `delegate` on the owner. A direct child of the same creator can also execute a task. Use an agent object, since a string throws `TypeError`. A denied access check leaves the draft in `created`. A pending fork check delays dispatch and can reject it with `FORK_ACCESS_DENIED`.

`delegate(target)` returns the same task. The owner retains the record, journal, parent and conversation ordering. The executor supplies its own queue, model, instruction and window. It receives only the current assignment. Its limits can tighten `task.limits`. Tool access must satisfy the task, initiator, owner and executor. Events and tool calls identify the executor.

For a separate piece of work use `task.subtasks.create(request).delegate(target)`. This leaves an unsubmitted parent in draft and charges the tree for time and tokens. A parent with a final answer waits for delegated children in `working`, counted as `waiting`. It releases its slot, then publishes the saved answer without another model call. Read each child's answer separately. Canceling the parent stops unfinished descendants.

## Lifetime errors

| Error | What to check |
|---|---|
| `TemporaryAgentLimitError` (`TEMPORARY_AGENT_LIMIT`) | Inspect live children and dispose of idle temporary agents before retrying. |
| `AgentBusyError` (`AGENT_BUSY`) | Resolve drafts, pending work and live children before disposal. |
| `AgentDisposedError` (`AGENT_DISPOSED`) | Stop submitting work through this handle. Create a fresh agent for new work. |
| `AgentPersistentError` (`AGENT_PERSISTENT`) | A declared agent lives until shutdown. Use `drain` to close its queue. |

## See also

[Agents](index.md) · [Task control](task.md#control-execution) · [Stock lookup project](../../guides/ai-agent.md)
