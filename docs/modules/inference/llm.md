# Chat

Call a language model from a JavaScript module with `model.chat`. The module supplies the conversation, chooses how to receive the answer and decides whether to execute any requested function.

## Configuration

Add this declaration to a copy of [Hello World](../../getting-started.md). Replace the local address and provider model name with those of a compatible chat service. Spore sends requests to `/v1/chat/completions` for this example.

```toml
[[model]]
id = "assistant"
engine = "openai-chat"
base_url = "http://127.0.0.1:8001/v1/"
model = "chat-model"
```

See [external connections](model.md#external-connections) for the required URL and model name, optional key and client, and [queues and retries](model.md#queues-and-retries) for concurrency limits.

| Optional field | Type | Default | Description |
|---|---|---|---|
| `stream` | boolean | `false` | Request incremental output. Override per handle in `Model.get`. |
| `enable_thinking` | boolean | Omitted | Forward this top-level field only for providers that understand it. |
| `max_context_tokens` | positive integer | Unset | Context budget for agent use. Direct calls keep the supplied history. |
| `token_counting` | string | `"auto"` | `"auto"`, `"estimate"`, `"provider"` or `"local"`. Local agents accept only the first two. |

Optional flags in `[model.capabilities]` describe provider features. These differ from the module's [JS capabilities](../index.md#capabilities). For example, the following declaration allows tool calls but requests at most one per answer.

```toml
[model.capabilities]
tools = true
parallel_tool_calls = false
structured_output = true
```

Other boolean flags are `vision`, `audio` and `video`. Omission leaves support unknown. An explicit `false` blocks that feature. The combination `tools = false` and `parallel_tool_calls = true` is invalid.

## JS API

Use each example separately as `src/main.js`. Enable `model` and `console` if restricting the module's capabilities. In strict mode grant `run` on `model:assistant`.

```js
const model = Model.get("assistant");
const messages = [{ role: "user", content: "What is the capital of Italy?" }];
const first = await model.chat(messages);
console.log(first.message.content);

messages.push(first.message, { role: "user", content: "Return JSON with a city field." });
const result = await model.chat(messages, { responseFormat: { type: "json_object" } });
console.log(result.json.city);
```

With a provider that supports JSON output, the second log should contain `Rome`. Generated text can vary. Spore retains no conversation between these direct calls. Append the assistant message and next user message yourself.

### Arguments and result

`await model.chat(messages, options?)` accepts a nonempty array. Each message has a role (`system`, `user`, `assistant` or `tool`) and content. Use strings for ordinary text. The sections below cover tool messages and multipart user input.

| Option | Type | Default | Purpose |
|---|---|---|---|
| `maxTokens` | positive integer up to 4,294,967,295 | Omitted | Set the provider's `max_tokens` output bound. |
| `responseFormat` | object | Text | Request a JSON object or a named JSON schema. |
| `tools` | array | No functions | Declare available functions and argument schemas. |
| `onText` | function | None | Receive text in the calling instance. |
| `channel` | message channel | None | Deliver events to another consumer. Mutually exclusive with `onText`. |
| `requestId` | nonempty string | Generated | Correlate events from a single call. |

The result includes `message` and `finishReason`. Structured output keeps the original response string in `message.content` and adds the parsed value in `json`. Usage may include `inputTokens`, `outputTokens` and `totalTokens`. Treat missing counters as unknown.

### Streaming

```js
const model = Model.get("assistant", { stream: true });
const result = await model.chat([{ role: "user", content: "Describe a sunrise." }], {
    onText(text) {
        console.log(text);
    }
});
console.log(result.finishReason);
```

The callback receives nonempty text fragments in order. Spore awaits a returned promise before delivering another fragment. A thrown exception or rejected promise stops generation. With streaming disabled, the callback receives the entire nonempty text once. Either way, awaiting `chat` returns the assembled result.

To receive events in another instance, pass `channel: Channel.get("generation")` instead of `onText`. Use a published [message channel](../messaging/channel.md#configuration) with `policy = "block"` and grant `send`. Run the receiver concurrently. A full queue pauses reading from HTTP. Closing the channel cancels the call. Completing the call leaves the channel open.

Decode `Codec.unmarshal(message.getField("event"))` in the receiver. Each event carries `requestId` and `type`. A `delta` carries `text`, `done` carries the final result fields and `error` carries `code` and `message`. Validation can reject a call before any event is sent.

### Function calls and JSON Schema

The following example lets the model ask for a stock count. The module handles only `check_stock` and limits the exchange to four requests. A successful answer for SKU A prints `3`.

```js
const model = Model.get("assistant");
const messages = [{ role: "user", content: "Use check_stock for SKU A and return the count." }];
const options = {
    tools: [{
        name: "check_stock",
        description: "Look up a product by SKU",
        inputSchema: {
            type: "object", properties: { sku: { type: "string" } },
            required: ["sku"], additionalProperties: false
        }
    }],
    responseFormat: {
        type: "json_schema", name: "stock",
        schema: {
            type: "object", properties: { count: { type: "integer" } },
            required: ["count"], additionalProperties: false
        }
    }
};
const stock = new Map([["A", 3]]);
let answer;
for (let step = 0; step < 4; step++) {
    const result = await model.chat(messages, options);
    if (result.finishReason !== "tool_calls") {
        answer = result.json;
        break;
    }
    messages.push(result.message);
    for (const call of result.message.toolCalls) {
        if (call.name !== "check_stock") throw Error("Unknown function");
        const count = stock.get(call.arguments.sku) ?? 0;
        messages.push({ role: "tool", toolCallId: call.id, content: JSON.stringify({ count }) });
    }
}
if (!answer) throw Error("No final answer within four requests");
console.log(answer.count);
```

Use unique function names. Function and schema names accept 1–64 ASCII letters, digits, hyphens or underscores. Spore checks that calls match the supplied names and argument schemas. It returns the calls to your code for execution. For `tool_calls` the assistant content can be `null` and `json` is absent. Append one tool result per call with the matching `toolCallId` and send the options again.

Spore requests strict schema output and checks the final JSON locally. References within the schema are allowed. Spore does not fetch files or remote definitions. A truncated JSON response fails validation even if it includes a partial answer.

### Multimodal input

A user message can have a nonempty array of ordered parts. This example also requires `volume`, read access to a volume named `frames`, and a provider with vision and JSON support.

```js
const bytes = await Volume.get("frames").get("gate.jpg").read();
const result = await Model.get("assistant").chat([{
    role: "user",
    content: [
        { type: "text", text: "Count the cars. Return JSON with a count field." },
        { type: "image", data: bytes, mimeType: "image/jpeg" }
    ]
}], { responseFormat: { type: "json_object" } });
console.log(result.json.count);
```

| Part type | Required fields | Feature |
|---|---|---|
| `text` | `text` string | Basic text |
| `image` | `data` with `image/jpeg`, `image/png` or `image/webp`. A native [Image](../media/image.md) without `mimeType` is encoded as JPEG. | `vision` |
| `audio` | `data` with `audio/wav` or `audio/mpeg` | `audio` |
| `video` | `data` with `video/mp4` via the `video_url` extension | `video` |

For binary parts use `Bytes` or `Uint8Array` and set `mimeType`. Spore snapshots the visible array range before returning the promise. It checks that data is present and the MIME type is supported. The provider decodes the bytes. The entire request, including base64 media, is assembled in memory. The file path stays local.

## Errors

Direct calls reject malformed messages, unknown options, getters and invalid histories with `TypeError`. When an agent constructs an invalid request it may report `ModelInvalidRequestError` (`MODEL_INVALID_REQUEST`).

| Class | Code | Action |
|---|---|---|
| `ModelUnsupportedError` | `MODEL_UNSUPPORTED` | Check capabilities, media types and requested modes. |
| `ModelInvalidResponseError` | `MODEL_INVALID_RESPONSE` | Verify the provider's reply, function names and call structure. |
| `ModelInvalidJsonError` | `MODEL_INVALID_JSON` | Check for truncation and the requested output format. |
| `ModelSchemaViolationError` | `MODEL_SCHEMA_VIOLATION` | Compare tool arguments or the final JSON with the supplied schema. |
| `ModelRefusalError` | `MODEL_REFUSAL` | Handle the refusal explicitly. |
| `ModelStreamInterruptedError` | `MODEL_STREAM_INTERRUPTED` | The stream ended without a complete finish signal. Keep partial output separate from a complete answer. |

## See also

[Inference](index.md) · [Agent with a local tool](../../guides/ai-agent.md) · [Model errors](model.md#errors) · [Queues and retries](model.md#queues-and-retries) · [Message](../messaging/message.md)
