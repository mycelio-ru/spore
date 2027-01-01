# Built-in APIs

Spore registers built-in objects in the JavaScript context. For example, call `Instance.getVar("count")` directly. Use `import` for your own JavaScript helpers.

## Find an API

| Task | Entry points |
|---|---|
| [Run an instance](runtime/index.md) | [Instance](runtime/instance.md), [console](runtime/console.md), [startup hooks](runtime/hooks.md) |
| Check an action or record progress | [Access](runtime/access.md), [Metric](runtime/metric.md) |
| [Exchange data](messaging/index.md) | [Channel](messaging/channel.md), [Message](messaging/message.md), [pipe routes](messaging/pipe.md) |
| [Convert data](data/index.md) | [Bytes](data/bytes.md), [Codec](data/codec.md), [Tensor](data/tensor.md) |
| [Store data](storage/index.md) | [Volume](storage/volume.md), [File](storage/file.md), [Database](storage/database.md), [DatabaseValue](storage/database-value.md) |
| [Handle network traffic](network/index.md) | [HTTP handlers](network/http-server.md), [HttpClient](network/http-client.md), [WebSocketSession](network/websocket.md) |
| [Process media](media/index.md) | [Grabber](media/grabber.md), [Recorder](media/recorder.md), [Image](media/image.md), [Canvas](media/canvas.md), [AudioInput](media/audio-input.md), [AudioOutput](media/audio-output.md) |
| [Process signals](signal/index.md) | [SignalDevice](signal/device.md), [SignalGraph](signal/graph.md), [SignalProcessor](signal/processor.md), [DSP plugins](signal/plugin.md) |
| [Run inference](inference/index.md) | [Model](inference/model.md), [ONNX](inference/onnx.md), [Chat](inference/llm.md), [Embeddings](inference/embeddings.md) |
| [Run agents](agents/index.md) | [Agent](agents/agent.md), [Context](agents/context.md), [Task](agents/task.md), [Event](agents/event.md), [Artifact](agents/artifact.md) |
| Equip an agent | [Tool](agents/tool.md), [Memory](agents/memory.md), [MemoryEntry](agents/memory-entry.md), [hooks](agents/hooks.md) |
| Connect agents and tools across services | [A2A](agents/a2a.md), [MCP](agents/mcp.md) |
| Handle runtime errors | [SporeError](#sporeerror), [error classes](#error-classes) |

Try the [stock lookup guide](../guides/ai-agent.md) for a working agent with a local tool.

## Capabilities

Omit `capabilities` to enable all built-in APIs for a module. Set an explicit list in `[module.js]` to limit what its code and imports can access. An instance group inherits the list and may narrow it in `[instance.js]`. Unknown names or an attempt to expand the list fail configuration loading.

In [Hello World](../getting-started.md), insert this table immediately after the module entry point.

```toml
[module.js]
capabilities = ["instance", "console"]
```

The greeting still works. A reference to `Channel` in this context would now throw `ReferenceError`. An empty list disables built-ins, including `Access`. With a nonempty selection, Spore provides `Access` and the base error types automatically.

| Capability names | Additional capabilities enabled |
|---|---|
| `channel` | `message` |
| `message` | `image`, `bytes` |
| `canvas`, `media` | `image` |
| `image`, `model` | `tensor` |
| `codec`, `database`, `http_client`, `websocket`, `audio` | `bytes` |
| `console`, `instance`, `metric`, `bytes`, `tensor`, `volume`, `signal`, `memory`, `agent`, `tool` | None |

Dependencies apply transitively. `channel` makes `Message` available, but you still need `codec` to call `Codec.marshal`. A [resource permission](runtime/access.md) determines whether a caller can act on a named resource.

## Execution limits

Set these fields in `[module.js.limits]`. A group can lower inherited limits in `[instance.js.limits]`. Omitted values inherit the parent's limit, if any.

| Field | What it bounds |
|---|---|
| `max_call_depth` | Nested calls, subject to engine limits |
| `max_pending_operations` | Outstanding native operations |
| `max_timers` | Active timers |
| `max_imports` | Imports that load modules outside the cache |
| `max_source_size` | Combined size of the entry point and loaded JS and JSON files, such as `"1MiB"` |
| `execution_timeout` | Duration of the entire run, such as `"30s"` |

Use positive counts, except that `max_imports = 0` disables new imports. Leave the timeout unset at both levels for an indefinitely running instance. A synchronous loop can delay timeout handling. See [execution and scheduling](../engine.md).

## SporeError

Spore exceptions inherit from `SporeError` and JavaScript `Error`. Use `instanceof` for a family of failures or `code` for one condition. Inspect `name`, `source`, `message`, `retryable`, `details` and the optional `cause`. Invalid arguments and missing handles can also raise ordinary `TypeError` and `ReferenceError` exceptions.

```js
try {
    await task.wait({timeout: 5000});
} catch (error) {
    if (!(error instanceof SporeError) || error.code !== "TASK_WAIT_TIMEOUT") throw error;
    console.log("Still waiting for task", task.id);
}
```

A timeout here stops only the wait. Also inspect [task status](agents/task.md#wait-for-a-result) for failures returned as data. Events and hook outcomes may carry a code without an exception.

### Error classes

The code determines the concrete class across subsystems, including each link in a restored cause chain. `A2AError`, `ArtifactError` and `RecoveryError` inherit from `AgentError`. Other base classes derive from `SporeError`. `ChannelClosedError` requires the channel API.

See the relevant operation for handling advice. Start with [access](runtime/access.md#errors), [channels](messaging/channel.md#errors), [HTTP](network/http-server.md#errors), [storage](storage/database.md#errors), [models](inference/model.md#errors), [tasks](agents/task.md), [tools](agents/tool.md#errors) or [memory](agents/memory.md).

| Code | Class | Parent |
|---|---|---|
| `A2A_CANCEL_UNSUPPORTED` | `A2ACancelUnsupportedError` | `A2AError` |
| `A2A_FORK_UNSUPPORTED` | `A2AForkUnsupportedError` | `A2AError` |
| `A2A_HTTP_ERROR` | `A2AHttpError` | `A2AError` |
| `A2A_INVALID_RESPONSE` | `A2AInvalidResponseError` | `A2AError` |
| `A2A_NOT_CANCELABLE` | `A2ANotCancelableError` | `A2AError` |
| `A2A_NO_INTERFACE` | `A2ANoInterfaceError` | `A2AError` |
| `A2A_REJECTED` | `A2ARejectedError` | `A2AError` |
| `A2A_RPC_ERROR` | `A2ARpcError` | `A2AError` |
| `A2A_SEND_UNKNOWN` | `A2ASendUnknownError` | `A2AError` |
| `A2A_SHUTDOWN` | `A2AShutdownError` | `A2AError` |
| `A2A_STREAM_INTERRUPTED` | `A2AStreamInterruptedError` | `A2AError` |
| `A2A_TASK_FAILED` | `A2ATaskError` | `A2AError` |
| `A2A_TRANSPORT_ERROR` | `A2ATransportError` | `A2AError` |
| `A2A_UNSUPPORTED_PART` | `A2AUnsupportedPartError` | `A2AError` |
| `A2A_UNSUPPORTED_STATE` | `A2AUnsupportedStateError` | `A2AError` |
| `AGENT_ACCESS_DENIED` | `AgentAccessDeniedError` | `AgentError` |
| `AGENT_BUSY` | `AgentBusyError` | `AgentError` |
| `AGENT_DISPOSED` | `AgentDisposedError` | `AgentError` |
| `AGENT_DRAINING` | `AgentDrainingError` | `AgentError` |
| `AGENT_ID_IN_USE` | `AgentIdInUseError` | `AgentError` |
| `AGENT_NOT_READY` | `AgentNotReadyError` | `AgentError` |
| `AGENT_PERSISTENT` | `AgentPersistentError` | `AgentError` |
| `AGENT_START_DENIED` | `AgentStartDeniedError` | `AgentError` |
| `CONTEXT_BUSY` | `ContextBusyError` | `AgentError` |
| `CONTEXT_OVERFLOW` | `ContextOverflowError` | `AgentError` |
| `DELEGATE_ACCESS_DENIED` | `DelegateAccessDeniedError` | `AgentError` |
| `DELEGATE_CANCELLED` | `DelegateCancelledError` | `AgentError` |
| `EVENT_STREAM_OVERFLOW` | `EventStreamOverflowError` | `AgentError` |
| `FORK_ACCESS_DENIED` | `ForkAccessDeniedError` | `AgentError` |
| `FORK_CANCELLED` | `ForkCancelledError` | `AgentError` |
| `INPUT_HANDLER_CANCELED` | `InputHandlerCanceledError` | `AgentError` |
| `INPUT_HANDLER_FAILED` | `InputHandlerError` | `AgentError` |
| `QUEUE_FULL` | `QueueFullError` | `AgentError` |
| `RUN_ACCESS_DENIED` | `RunAccessDeniedError` | `AgentError` |
| `RUN_CANCELLED` | `RunCancelledError` | `AgentError` |
| `STEP_ACCESS_DENIED` | `StepAccessDeniedError` | `AgentError` |
| `STEP_CANCELLED` | `StepCancelledError` | `AgentError` |
| `STEP_LIMIT` | `StepLimitError` | `AgentError` |
| `STORAGE_LIMIT` | `StorageLimitError` | `AgentError` |
| `TASK_CLOSED` | `TaskClosedError` | `AgentError` |
| `TASK_EXPIRED` | `TaskExpiredError` | `AgentError` |
| `TASK_INVALID_STATE` | `TaskInvalidStateError` | `AgentError` |
| `TASK_NOT_FOUND` | `TaskNotFoundError` | `AgentError` |
| `TEMPORARY_AGENT_LIMIT` | `TemporaryAgentLimitError` | `AgentError` |
| `TIME_LIMIT` | `TimeLimitError` | `AgentError` |
| `TOKEN_LIMIT` | `TokenLimitError` | `AgentError` |
| `TOOL_CALL_LIMIT` | `ToolCallLimitError` | `AgentError` |
| `ARTIFACT_CORRUPT` | `ArtifactCorruptError` | `ArtifactError` |
| `ARTIFACT_DELETED` | `ArtifactDeletedError` | `ArtifactError` |
| `ARTIFACT_DELETE_FAILED` | `ArtifactDeleteError` | `ArtifactError` |
| `ARTIFACT_INDEX_FAILED` | `ArtifactIndexError` | `ArtifactError` |
| `ARTIFACT_INITIATOR_UNSUPPORTED` | `ArtifactInitiatorUnsupportedError` | `ArtifactError` |
| `ARTIFACT_IN_USE` | `ArtifactInUseError` | `ArtifactError` |
| `ARTIFACT_NOT_FOUND` | `ArtifactNotFoundError` | `ArtifactError` |
| `ARTIFACT_NOT_TEXT` | `ArtifactNotTextError` | `ArtifactError` |
| `ARTIFACT_READ_FAILED` | `ArtifactReadError` | `ArtifactError` |
| `ARTIFACT_REMOTE_UNSUPPORTED` | `ArtifactRemoteUnsupportedError` | `ArtifactError` |
| `ARTIFACT_TOO_LARGE` | `ArtifactTooLargeError` | `ArtifactError` |
| `ARTIFACT_WRITE_FAILED` | `ArtifactWriteError` | `ArtifactError` |
| `DATABASE_OUTCOME_UNKNOWN` | `DatabaseOutcomeUnknownError` | `DatabaseError` |
| `DATABASE_READ_FAILED` | `DatabaseReadError` | `DatabaseError` |
| `DATABASE_TIMEOUT` | `DatabaseTimeoutError` | `DatabaseError` |
| `DATABASE_UNAVAILABLE` | `DatabaseUnavailableError` | `DatabaseError` |
| `DATABASE_WRITE_FAILED` | `DatabaseWriteError` | `DatabaseError` |
| `ACCESS_DENIED` | `AccessDeniedError` | `SporeError` |
| `CHANNEL_CLOSED` | `ChannelClosedError` | `SporeError` |
| `HOOK_DENIED` | `HookDeniedError` | `SporeError` |
| `JS_PENDING_LIMIT` | `JsPendingLimitError` | `JsError` |
| `JS_TIMER_LIMIT` | `JsTimerLimitError` | `JsError` |
| `MEMORY_ENTRY_LIMIT` | `MemoryEntryLimitError` | `MemoryError` |
| `MEMORY_ENTRY_NOT_FOUND` | `MemoryEntryNotFoundError` | `MemoryError` |
| `MEMORY_ENTRY_PINNED` | `MemoryEntryPinnedError` | `MemoryError` |
| `MEMORY_ENTRY_TOO_LARGE` | `MemoryEntryTooLargeError` | `MemoryError` |
| `MEMORY_EXTRACTION_SKIPPED` | `MemoryExtractionSkippedError` | `MemoryError` |
| `MEMORY_EXTRACTION_TIMEOUT` | `MemoryExtractionTimeoutError` | `MemoryError` |
| `MEMORY_INVALID_SOURCE` | `MemoryInvalidSourceError` | `MemoryError` |
| `MEMORY_LOCAL_LINK_UNSUPPORTED` | `MemoryLocalLinkUnsupportedError` | `MemoryError` |
| `MEMORY_RELATION_CYCLE` | `MemoryRelationCycleError` | `MemoryError` |
| `MEMORY_RELATION_NOT_FOUND` | `MemoryRelationNotFoundError` | `MemoryError` |
| `MEMORY_SEARCH_UNAVAILABLE` | `MemorySearchUnavailableError` | `MemoryError` |
| `MEMORY_STORAGE_LIMIT` | `MemoryStorageLimitError` | `MemoryError` |
| `MEMORY_VERSION_CONFLICT` | `MemoryVersionConflictError` | `MemoryError` |
| `MODEL_ACCESS_DENIED` | `ModelAccessDeniedError` | `ModelError` |
| `MODEL_AUTH_FAILED` | `ModelAuthError` | `ModelError` |
| `MODEL_CANCELLED` | `ModelCancelledError` | `ModelError` |
| `MODEL_EMBEDDING_DIMENSION_MISMATCH` | `ModelEmbeddingDimensionMismatchError` | `ModelError` |
| `MODEL_INVALID_INPUT` | `ModelInvalidInputError` | `ModelError` |
| `MODEL_INVALID_JSON` | `ModelInvalidJsonError` | `ModelError` |
| `MODEL_INVALID_REQUEST` | `ModelInvalidRequestError` | `ModelError` |
| `MODEL_INVALID_RESPONSE` | `ModelInvalidResponseError` | `ModelError` |
| `MODEL_NOT_FOUND` | `ModelNotFoundError` | `ModelError` |
| `MODEL_QUEUE_FULL` | `ModelQueueFullError` | `ModelError` |
| `MODEL_RATE_LIMIT` | `ModelRateLimitError` | `ModelError` |
| `MODEL_REFUSAL` | `ModelRefusalError` | `ModelError` |
| `MODEL_REQUEST_FAILED` | `ModelRequestError` | `ModelError` |
| `MODEL_RUN_FAILED` | `ModelRunError` | `ModelError` |
| `MODEL_SCHEMA_VIOLATION` | `ModelSchemaViolationError` | `ModelError` |
| `MODEL_STREAM_INTERRUPTED` | `ModelStreamInterruptedError` | `ModelError` |
| `MODEL_TIMEOUT` | `ModelTimeoutError` | `ModelError` |
| `MODEL_UNAVAILABLE` | `ModelUnavailableError` | `ModelError` |
| `MODEL_UNSUPPORTED` | `ModelUnsupportedError` | `ModelError` |
| `MODEL_WORKER_FAILED` | `ModelWorkerError` | `ModelError` |
| `RECOVERY_FAILED` | `RecoveryFailedError` | `RecoveryError` |
| `RECOVERY_INITIATOR_UNSUPPORTED` | `RecoveryInitiatorUnsupportedError` | `RecoveryError` |
| `RECOVERY_UNSUPPORTED` | `RecoveryUnsupportedError` | `RecoveryError` |
| `RECOVERY_WRITE_FAILED` | `RecoveryWriteError` | `RecoveryError` |
| `HTTP_MODULE_TIMEOUT` | `HttpModuleTimeoutError` | `TimeoutError` |
| `HTTP_TIMEOUT` | `HttpTimeoutError` | `TimeoutError` |
| `JS_EXECUTION_TIMEOUT` | `JsExecutionTimeoutError` | `TimeoutError` |
| `TASK_WAIT_TIMEOUT` | `TaskWaitTimeoutError` | `TimeoutError` |
| `TOOL_ACCESS_DENIED` | `ToolAccessDeniedError` | `ToolError` |
| `TOOL_CANCELLED` | `ToolCancelledError` | `ToolError` |
| `TOOL_EXECUTION_FAILED` | `ToolExecutionError` | `ToolError` |
| `TOOL_INVALID_ARGUMENTS` | `ToolInvalidArgumentsError` | `ToolError` |
| `TOOL_INVALID_RESULT` | `ToolInvalidResultError` | `ToolError` |
| `TOOL_RESULT_TOO_LARGE` | `ToolResultTooLargeError` | `ToolError` |
| `TOOL_TIMEOUT` | `ToolTimeoutError` | `ToolError` |
| `TOOL_UNAVAILABLE` | `ToolUnavailableError` | `ToolError` |
| `UNKNOWN_TOOL_RESULT` | `UnknownToolResultError` | `ToolError` |
