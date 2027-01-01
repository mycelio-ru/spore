# Model

Each `[[model]]` declaration associates an application ID with one engine. The ID selects the resource in JavaScript. External models also carry the provider's model name, which may be different.

## Configuration

Each declaration requires a unique string `id` and an `engine`. Pick the engine by the operation you need.

| Engine | Required settings | Entry point |
|---|---|---|
| `"onnxruntime"` | [Graph path](onnx.md#configuration) | `await model.run(tensor)` |
| `"openai-chat"` | [Provider model name and base URL](llm.md#configuration) | `await model.chat(messages, options?)` |
| `"openai-embeddings"` | [Provider model name and base URL](embeddings.md#configuration) | Memory search via `embedding_model` in `[runtime]` |

### External connections

Specify a nonempty `model` string and one absolute HTTP or HTTPS `base_url` ending in `/`. Set the base either on the model or on a named [HTTP client](../network/http-client.md#configuration) selected by `http_client`. Omit credentials, query and fragment from the URL. Spore appends `chat/completions` or `embeddings`.

```toml
[[http-client]]
id = "provider"
base_url = "https://provider.example/v1/"
timeout = "30s"
max_response_size = "4MiB"

[[model]]
id = "assistant"
engine = "openai-chat"
http_client = "provider"
model = "chat-model"
api_key = "${API_KEY}"
```

Replace the address and provider model name. The optional `api_key` supplies a bearer token. Use an environment variable and omit the client's `Authorization` header when setting it. Without a named client, the system client uses a 10-second timeout and a 1 MiB response limit.

### Queues and retries

The optional tables below follow the external model declaration and show the defaults.

```toml
[model.limits]
max_concurrent_requests = 16
max_queue_size = 128

[model.retry]
max_attempts = 1
backoff = "500ms"
max_backoff = "10s"
```

The concurrency limit and attempt count are positive integers. Queue size is a nonnegative integer. Use durations with `0 ≤ backoff ≤ max_backoff`. Set `max_attempts = 3` for up to two retries.

Chat calls share a queue across instances for each model ID. Waiting calls enter in order. With `max_queue_size = 0` a busy model rejects excess calls immediately. An active call holds its slot through streaming and retry delays. Cancellation releases the slot.

Each attempt gets its own client timeout. The first retry waits between half and all of `backoff`. The upper bound doubles up to `max_backoff`. A provider's `Retry-After` in seconds or HTTP date form can extend the wait. A delay beyond the cap ends the call with the original error.

A timeout, unavailable service, rate limit, malformed response or early stream failure may trigger a retry. Once chat emits text, Spore avoids replaying the call. Authorization failures and output schema violations also end the request. After a successful retry, token usage sums the available counters. `usage.incomplete` indicates missing data.

## JS API

In the [CPU example](../../guides/inference.md), `Model.get("double")` returns a handle to the shared session. Lookup is synchronous. For chat, `Model.get("assistant", { stream: true })` overrides the stream setting only for that handle. The optional object accepts only the boolean `stream` field.

Enable the `model` [capability](../index.md#capabilities), which also exposes `Tensor`. In [strict mode](../runtime/access.md), grant `run` on the model ID for computation. A model handle does not reveal the API key or grant direct access to the named HTTP client.

## Errors

An unknown or hidden ID throws `ReferenceError`. Invalid options, the wrong input type or calling a method on the wrong engine cause `TypeError`. A failed runtime permission check gives `AccessDeniedError` (`ACCESS_DENIED`).

For model failures, inspect `error.code` and `error.details.modelId`. Provider error bodies are withheld. Handle the following subclasses of `ModelError` according to the cause.

| Class | Code | Action |
|---|---|---|
| `ModelQueueFullError` | `MODEL_QUEUE_FULL` | Reduce concurrent work or wait for capacity. |
| `ModelTimeoutError` | `MODEL_TIMEOUT` | Compare response time with the client deadline. |
| `ModelUnavailableError` | `MODEL_UNAVAILABLE` | Check connectivity and service availability. |
| `ModelRateLimitError` | `MODEL_RATE_LIMIT` | Reduce request rate and observe the provider's delay. |
| `ModelAuthError` | `MODEL_AUTH_FAILED` | Check the key and client headers. |
| `ModelNotFoundError` | `MODEL_NOT_FOUND` | Verify the provider's model name and URL. |
| `ModelRequestError` | `MODEL_REQUEST_FAILED` | Inspect the request and provider logs. |
| `ModelCancelledError` | `MODEL_CANCELLED` | Stop processing the canceled call. |
| `ModelAccessDeniedError` | `MODEL_ACCESS_DENIED` | For an agent call, inspect its `beforeModel` policy. |

## See also

[Inference](index.md) · [ONNX failures](onnx.md#errors) · [Chat failures](llm.md#errors) · [Embeddings](embeddings.md)
