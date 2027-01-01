# Test a project with observable results

## Problem

A server can remain up after an instance fails. An output file from a previous run can also make a broken test look successful.

## Recommendation

Run a copy in a fresh directory. Check an input-specific result, the number of completed runs and an expected failure. Stop the process explicitly. Record the binary version and any external dependency versions.

## Rationale

[Server shutdown](../cli.md#serve) and workload completion are separate events. Running the same project twice also exposes stale files, unexpected append behavior and process-local state.

## Example

Use the [file project](../guides/file-processing.md). Start each run with `spore serve`, check the current attempt in the logs and press Ctrl+C before inspecting output or starting the next run.

| Input in `asset/jobs.json` | Expected outcome |
|---|---|
| Original fixture | `Ready jobs 2`, one completed instance and `[1,3]` in `output/ready.json` |
| `[{"id":7,"ready":true}]` | `Ready jobs 1` and exactly `[7]` |
| Malformed JSON such as `[` | Parse failure. The previous `[7]` can still exist. |

For a service, pair a successful request with a [malformed request](../guides/http-service.md#check-failure-cases). For an agent, assert the selected tool and its actual result in the [journal](../modules/agents/event.md) before comparing the generated answer.

## Trade-offs

A fixture makes a regression easy to reproduce. It cannot verify the real provider, hardware or production permissions. Keep a separate integration check for those dependencies and document which tests use substitutes.
