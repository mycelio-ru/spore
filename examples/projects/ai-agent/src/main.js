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
