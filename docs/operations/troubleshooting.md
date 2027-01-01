# Troubleshooting

Find the first failing stage. Start from the exact [configuration path](../cli.md) and binary version used by the process. Reproduce the problem with one request or input record before changing several settings.

## Startup and execution

| Symptom | Check | Action |
|---|---|---|
| A project works in a shell but fails as a service | Look for a missing variable, entry file, native library or write permission under the service account. | Use an explicit configuration path, supply the environment and check [path resolution](../config.md#paths). |
| Startup reports an address already in use | Compare all HTTP and metrics listeners with running processes. | Stop the old copy gracefully or assign distinct addresses. |
| No application output | Check `level`, `min`, the entry point, capability list and [startup hooks](../modules/runtime/hooks.md). | Enable `info`, start one instance and check its first error. |
| `Runtime idle` after an error | Find `retry=false` for the last run and compare with `Instance completed`. | Fix the original error. Re-run the [failure example](logging.md#reproduce-a-failed-run) to check detection. |
| The process stays alive after output | Check for successful completion and open services or declared agents. | Verify results and send `SIGINT` when work is complete. |

## Data and requests

| Symptom | Check | Action |
|---|---|---|
| A producer waits indefinitely | Check the receiver, channel capacity and pipe destinations. | Start a reader before awaiting a zero-capacity send. Drain all blocking destinations. |
| The consumer waits after the last item | Check which writer owns closure. | Close the channel once the last writer finishes and handle [ChannelClosedError](../modules/messaging/channel.md#errors). |
| `ReferenceError` on a built-in or lookup | Distinguish an unavailable global from a hidden resource ID. | Check [capabilities](../modules/index.md#capabilities), publication, spelling and [grants](../modules/runtime/access.md). |
| HTTP 400, 405 or 413 | Compare JSON, method and byte count with the endpoint. | Try the known [echo request](../guides/http-service.md#try-a-request) and change one field at a time. |
| An output file exists after a failed run | Compare its contents with current input and the latest completion log. | Use a fresh output directory and repeat the [file check](../guides/file-processing.md#check-the-result). |
| A signal reader reports closure | Check the graph's generation and `await graph.wait()`. | Handle failure separately from EOF and get new handles after a [restart](../modules/signal/graph.md#generations). |

## Tasks and tools

| Symptom | Check | Action |
|---|---|---|
| `task.wait()` returns without an answer | Inspect `task.status` and the last event. | Resume, answer or resolve the [pending approval](../modules/agents/task.md#approvals), then wait again. |
| `QUEUE_FULL` or `CONTEXT_BUSY` | Read `agent.stats` and the conversation policy. | Resolve pending turns or reduce submissions before changing [queue limits](../modules/agents/agent.md#queue). |
| `UNKNOWN_TOOL_RESULT` or `DATABASE_OUTCOME_UNKNOWN` | Inspect the external record and call ID. | Reconcile the original operation before retrying. See [recovery](../modules/agents/task.md#recovery). |
| History is visible but `wait` gives `TASK_NOT_FOUND` | Check whether the task is archived and the initiator and configuration still match. | Read the saved events and correct the [restore conditions](../modules/agents/task.md#restart-behavior) before restarting. |
