# Agents

An agent combines a model, instructions and a set of tools. Give it a task and Spore runs the loop that calls the model, executes requested tools and returns their results to the model. Your code can wait for an answer, follow live events or respond to a question along the way.

## Follow a stock lookup

In the [stock lookup project](../../../examples/projects/ai-agent/), an instance submits a question to `clerk`. The model picks `check_stock` and supplies a SKU. Spore checks permissions and the input schema, runs the inventory handler and passes its count back to the model. The program checks the tool result separately from the model's answer.

```js
const clerk = Agent.get("clerk");
const request = Task.builder().setMessage("How many units of A-17 are in stock?").build();
const task = clerk.tasks.create(request);
clerk.run(task);
await task.wait();
if (task.status === "completed") console.log(task.result.message.content);
else console.log(task.status, task.error?.code);
```

Follow the [guide](../../guides/ai-agent.md) to configure the provider and run the complete example. Then [set a budget and check approvals](../../best-practices/agents.md). Creating a request or registering a task costs no model calls. Running it can incur provider charges and trigger external actions.

## Choose a starting point

| Goal | Reference |
|---|---|
| Share an agent or create one for an instance | [Agent](agent.md) covers lifetime, queues, forks and delegation |
| Keep several turns together | [Context](context.md) covers history, concurrency and the input window |
| Submit work and handle interruptions | [Task](task.md) covers limits, input, approvals and recovery |
| Inspect execution or stream an answer | [Event](event.md) covers subscriptions and stored messages |
| Give the model a local operation | [Tool](tool.md) covers schemas, handlers and permissions |
| Check calls or observe transitions | [Hooks](hooks.md) covers callbacks and their order |
| Exchange files or large results | [Artifact](artifact.md) covers versions and retention |
| Keep notes across tasks | [Memory](memory.md) covers resources, scopes and task snapshots |
| Retrieve and edit notes | [MemoryEntry](memory-entry.md) covers search, sources, relations and versions |
| Connect a tool server | [MCP](mcp.md) covers importing and publishing tools |
| Delegate across services | [A2A](a2a.md) covers remote tasks and publishing an agent |

The `agent` capability provides the task and conversation APIs. Direct tool calls and direct memory access use separate `tool` and `memory` capabilities. Check [resource grants](../runtime/access.md) for both the initiating code and the agent.
