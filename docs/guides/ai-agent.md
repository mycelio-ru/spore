# Ask an agent to check stock

[Example project](../../examples/projects/ai-agent/)

Use a chat model to select a local tool, then inspect the task events to verify that the lookup happened. The example asks for SKU `A-17`. Only the JavaScript inventory contains the quantity.

## Connect a tool-capable model

Start a compatible chat service with tool calling enabled. The [shared example service](../../examples/README.md#shared-services-for-larger-projects) serves `Qwen` on port 8001. If you already have a service, replace `base_url` and `model` in [config.toml](../../examples/projects/ai-agent/config.toml). The local example needs no credentials. For an authenticated provider, see [external connections](../modules/inference/model.md#external-connections).

```toml
[[model]]
id = "assistant"
engine = "openai-chat"
base_url = "http://127.0.0.1:8001/v1/"
model = "Qwen"
```

Open `examples/projects/ai-agent/`. The project keeps the tool and the calling application in separate modules. Use the complete configuration from the project. The excerpts below explain how the pieces connect.

## Expose a local lookup

The [input schema](../../examples/projects/ai-agent/asset/check_stock.json) accepts an object with one required string named `sku`. The handler in `src/inventory.js` returns the matching quantity or zero for an unknown SKU.

```js
const stock = new Map([["A-17", 37]]);

export function checkStock({ sku }) {
    return { sku, count: stock.get(sku) ?? 0 };
}
```

Register the export as a tool and give the agent its ID. The inventory module needs no built-in APIs.

```toml
[[module]]
name = "inventory"
entrypoint = "inventory.js"

[module.js]
capabilities = []

[[tool]]
id = "check_stock"
description = "Return the quantity in stock for the given SKU."
module = "inventory"
handler = "checkStock"
input_schema = "asset/check_stock.json"

[[agent]]
id = "clerk"
model = "assistant"
instruction = "Use check_stock once for the requested SKU. Reply with the count only."
tools = ["check_stock"]
```

The project uses [strict access](../modules/runtime/access.md). The configuration grants three sets of permissions.

| Caller | Resource | Actions |
|---|---|---|
| Instance group `shop` | `agent:clerk` | `view` and `run` |
| Agent `clerk` | `model:assistant` | `run` |
| Both `shop` and `clerk` | `tool:check_stock` | `view` and `call` |

The tool list tells the agent which functions it may offer to the model. The grants determine whether the initiator and the agent may actually use them.

## Submit a task and inspect its history

The application in `src/main.js` limits the task to three steps, one tool call and 30 seconds of active execution.

```js
const clerk = Agent.get("clerk");
const request = Task.builder()
    .setMessage("How many units of SKU A-17 are available?")
    .setLimits({ maxSteps: 3, maxToolCalls: 1, timeoutMs: 30000 })
    .build();
const task = clerk.tasks.create(request);
clerk.run(task);
await task.wait();

for (const event of task.events.find()) {
    if (event.type === "toolCall") console.log("Called", event.data.name);
    if (event.type === "toolResult") console.log("Stock", event.data.result.count);
}
if (task.status !== "completed") throw Error(task.error?.code ?? task.status);
if (task.usage.toolCalls !== 1) throw Error("Expected one stock lookup");
console.log("Answer", task.result.message.content);
```

The first model response should ask for `check_stock` with `sku` set to `A-17`. Spore validates the arguments, runs the handler and supplies its result to the next model call. Compare this with [direct chat function calls](../modules/inference/llm.md#function-calls-and-json-schema), where your JS module runs the function loop.

`task.wait()` can return when a task pauses or needs input. Check `task.status` before reading the final result. The sample also checks the number of tool calls so a plausible answer without a lookup fails the example.

## Check the result

Run the following command from the project directory.

```sh
spore serve
```

A successful run with a model that follows the instruction looks like this.

```text
Called check_stock
Stock 37
Answer 37
```

The final wording depends on the provider. The first two lines come from the task's `toolCall` and `toolResult` events. To verify the source of the answer, change the quantity in `inventory.js` and restart Spore.

Wait for `Instance completed` and press Ctrl+C. A declared agent keeps the runtime available for new tasks, so you can finish this check without waiting for `Runtime idle`.

If you see `Expected one stock lookup`, check whether the provider supports tool calls and has tool selection enabled. If lookup fails before the first request, check both callers' grants. For connection failures, see [model errors](../modules/inference/model.md#errors).

## Explore further

Follow the [agent loop](../modules/agents/index.md), [stream events](../modules/agents/event.md#streaming) or [require approval](../modules/agents/task.md#approvals) before a tool runs. To check a SKU before dispatch, add a [tool hook](../modules/agents/hooks.md#configuration).
