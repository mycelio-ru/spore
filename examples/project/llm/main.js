const model = Model.get("assistant");
const stock = Tool.get("check_stock");
const definition = stock.definition();
const messages = [{
    role: "user",
    content: "Call check_stock for A-17. Copy the tool response verbatim as a flat JSON object with exactly two top-level keys: sku and count."
}];

const first = await model.chat(messages, {tools: [definition]});
const calls = first.message.toolCalls;
if (first.finishReason !== "tool_calls" || calls?.length !== 1 || calls[0].name !== definition.name) {
    throw Error("Expected one check_stock call");
}

const call = calls[0];
const result = await stock.call(call.arguments);
messages.push(first.message, {
    role: "tool",
    toolCallId: call.id,
    content: JSON.stringify(result)
});

const final = await model.chat(messages, {responseFormat: {type: "json_object"}});
if (final.json.sku !== result.sku || final.json.count !== result.count) {
    throw Error("Model answer differs from inventory");
}
console.log("Stock", final.json.sku, final.json.count);
