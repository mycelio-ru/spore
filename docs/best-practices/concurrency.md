# Choose instance counts

## Problem

A queue backs up. Raising the group's `max` alone leaves the same number of consumers running.

## Recommendation

Choose `min` for the number of runs you need at startup. Check whether each run can work independently. Increase one group at a time and measure the output. Size the shared worker pool separately.

## Rationale

The [scheduler](../engine.md#scheduling) starts `min` runs. An outstanding receive can yield to another instance on the same thread. A long synchronous loop can delay all runs assigned to it. Each run has private JS state, while named channels and files can be shared.

## Example

Append this table to the final `receivers` group of [producer and consumer](../guides/producer-consumer.md). Keep `instance_threads = 1` and run `spore serve`.

```toml
[[instance.scheduler]]
min = 2
max = 2
```

Look for three completed instances, one processed line per job ID across both readers and two `Queue drained` messages. Either reader can get any job. Compare the total, since one reader can process every job in a short run.

## Trade-offs

More consumers cost additional contexts and can reorder completion. Use a single consumer for strict ordering. Use a [pipe](../modules/messaging/pipe.md) for a separate delivery to each destination. Before adding worker threads, check [where the time goes](performance.md).
