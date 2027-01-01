# Retry only when the outcome is known

## Problem

A connection fails after a write. Retrying the whole instance may submit the same order twice or skip the job that the instance already removed from a queue.

## Recommendation

Catch an expected exception around the specific operation. Rethrow unexpected errors. For an external change, record a stable operation ID and check the destination after an ambiguous failure. Limit restarts until repeating the full entry point is safe.

## Rationale

A [restart](../modules/runtime/instance.md#scheduling-and-restarts) gets a new ID and local state. Shared channels keep their contents. An already received item has left the queue. A lost acknowledgement can leave a completed write behind. Check [task recovery](../modules/agents/task.md#recovery) on `UNKNOWN_TOOL_RESULT` and `DATABASE_OUTCOME_UNKNOWN`.

## Example

In the [consumer loop](../guides/producer-consumer.md#srcconsumerjs), keep decoding outside the read's `try` block. Confirm that normal closure prints `Queue drained`. Then, in a copy, add the following statement immediately after decoding the ID.

```js
if (id === 2) throw new Error("Cannot process job 2");
```

Run `spore serve`. Find the error for job 2 and the following attempt in the [log](../operations/logging.md). A later `Queue drained` cannot establish that job 2 succeeded.

## Trade-offs

Retries can hide short outages. Each attempt also consumes time and can repeat earlier actions. For nonrepeatable work, set `policy = "never"` or `max_retries = 0` and use explicit reconciliation. If losing a job is unacceptable, keep a durable work record outside the channel.
