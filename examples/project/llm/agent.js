const agent = Agent.get("stock_assistant");
const task = agent.tasks.create(Task.builder()
    .setMessage("Check the stock of A-17 using check_stock. Return only the quantity.")
    .build());
agent.run(task);
await task.wait();
if (task.status !== "completed") {
    throw Error(task.error?.code ?? task.status);
}

const events = type => task.events.find({filter: event => event.type === type});
const calls = events("toolCall");
const results = events("toolResult");
const finals = events("final");
if (calls.length !== 1 || results.length !== 1 || finals.length !== 1 ||
    task.usage.steps !== 2 || task.messages.find().length !== 2) {
    throw Error("Expected one tool call, two model steps and one final reply");
}
const call = calls[0].data;
const {callId, toolCallId, result} = results[0].data;
if (call.name !== "check_stock" || call.arguments.sku !== "A-17" ||
    call.callId !== callId || !toolCallId || call.toolCallId !== toolCallId ||
    result.sku !== "A-17" || result.count !== 37 ||
    task.result.message.content.trim() !== String(result.count)) {
    throw Error("Stock result does not match the tool call");
}
await Channel.get("result").send(finals[0].toMessage());
console.log("Agent stock", result.sku, result.count);
