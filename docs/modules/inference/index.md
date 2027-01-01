# Inference

Use a model directly when your module already knows what to compute. For example, a worker can run a tensor through a local graph, then send a textual summary to a chat model. Each step has its own model ID, input type and failure modes.

| Goal | Start here |
|---|---|
| Name a model, control access or set shared limits | [Model](model.md) |
| Run a local graph with a tensor and inspect named outputs | [ONNX](onnx.md) |
| Submit messages, receive streamed text or handle proposed function calls | [Chat](llm.md) |
| Find memory entries by meaning | [Embeddings](embeddings.md) |

The [CPU inference guide](../../guides/inference.md) uses a bundled graph. A chat call requires a compatible HTTP service. Memory search selects an embeddings model through the runtime configuration. None of these operations requires an agent.
