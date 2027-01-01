# Locate a bottleneck

## Problem

An end-to-end job is slow. Increasing threads, channel capacity and provider concurrency together makes it hard to tell which change helped.

## Recommendation

Keep input and output checks fixed. Measure a single stage and its wait for downstream capacity. Change one parameter and compare repeated runs under the same conditions.

## Rationale

A full blocking queue shifts time into the sender. High send duration can therefore indicate a slow receiver. A larger queue may reduce waits early in a run without improving sustained throughput.

## Example

In the [producer](../guides/producer-consumer.md#srcmainjs), add a histogram before the loop and time each send. This example uses the default capabilities and access mode.

```js
const latency = Metric.createRegistry().histogram("send_seconds", {
    help: "Elapsed time waiting for a send",
});
```

Replace the existing send and print the observation count after the loop.

```js
await latency.time(() => jobs.send(job));
```

```js
console.log("Sends", String(latency.getSampleCount()), latency.getSampleSum());
```

Verify `Sends 3` and all three processed IDs. For a comparison, use a larger fixed job count and vary only `capacity`. Keep console volume identical. Inspect [channel wait and residence metrics](../modules/runtime/metric.md#resource-metrics) to separate sender wait from time in the queue.

## Trade-offs

Per-item logs can dominate short tests. A local registry disappears with its instance. For continuous measurement, use a [named registry](../operations/monitoring.md), aggregate observations and keep label sets small.
