# Embeddings for memory search

Use an embeddings model for vector or hybrid search over memory entries. Spore selects it by the runtime's `embedding_model` setting. The search operation invokes the model internally.

## Configuration

Merge these settings into a project with a [system database](../../config.md#runtime-database). Add `embedding_model` to the existing `[runtime]` table if one is already present. Replace the example address and model name with those of your embeddings service.

```toml
[runtime]
embedding_model = "encoder"

[[model]]
id = "encoder"
engine = "openai-embeddings"
base_url = "http://127.0.0.1:8001/v1/"
model = "embedding-model"

[[memory]]
id = "notes"
```

Use the [external model settings](model.md#external-connections) for the required base URL and model name, optional `http_client` and `api_key`, and [limits and retries](model.md#queues-and-retries). The endpoint suffix is `embeddings`. Omit chat fields such as `stream`, `capabilities`, `enable_thinking`, `token_counting` and `max_context_tokens`.

## JS API

Enable `memory`. In strict mode the caller needs `read` on `memory:notes` and `run` on `model:encoder`. This search returns up to three address matches. With an empty memory it prints `0`.

```js
const results = await Memory.get("notes").entries.find({
    query: "Where can I pick up my order?",
    key: "address",
    mode: "hybrid",
    limit: 3
});
console.log(results.length);
```

Use `vector` for semantic similarity or `hybrid` to combine it with text matching. For local text matching alone, see [memory search](../../modules/agents/memory-entry.md#search).

### What leaves the process

On the first search, Spore sends the query and current entries in the selected scope matching `key`. Without a key, all current entries in that scope are candidates. JSON uses its database string representation. Empty text is skipped. Later calls send the query and versions that lack a compatible vector. An empty scope or `limit: 0` skips the model call.

> [!IMPORTANT]
> A result filter, similarity threshold or positive result limit applies after vector calculation. To restrict what the provider receives, select the appropriate scope and key before searching.

## Errors

| Exception | Cause and recovery |
|---|---|
| `MemorySearchUnavailableError` (`MEMORY_SEARCH_UNAVAILABLE`) | Configure a dedicated embeddings model or choose text search. |
| `ModelEmbeddingDimensionMismatchError` (`MODEL_EMBEDDING_DIMENSION_MISMATCH`) | Query and stored vectors have different dimensions. Verify the selected model and vector compatibility. |
| `AccessDeniedError` (`ACCESS_DENIED`) | Check both grants. Access may have changed during the search. |
| `ModelInvalidInputError` (`MODEL_INVALID_INPUT`) | Check the input supplied to the embeddings service. |
| `TypeError` | Check the search mode and option types. |

## See also

[Inference](index.md) · [External model errors](model.md#errors) · [Access](../runtime/access.md)
