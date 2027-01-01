# Metrics

Use a counter for completed work, a gauge for a value that can rise or fall, and a histogram for a distribution such as request duration. Use a named registry to share measurements across instances.

## Configuration

For a local test, use this `config.toml` and save the [example below](#js-api) as `worker.js`.

```toml
[logging]
level = "info"

[[metrics]]
id = "jobs"
prefix = "worker"
const_labels = { site = "lab" }
export = true

[[module]]
name = "worker"
entrypoint = "worker.js"

[[instance]]
id = "workers"
module = "worker"
```

The registry ID must be unique and nonempty. `system` is reserved. The prefix and constant labels are optional. Set `export = false` to keep a registry off the HTTP endpoint. [Configure the exporter](../../config.md#system-metrics) separately.

### Resource metrics

Attach a metrics table to a resource, for example `[[channel.metrics]]` after a channel declaration. Set `registry` to a registry ID (default `system`). Bind each registry at most once to a given resource. An explicit `collect` list replaces the defaults. An empty list turns off collection for that binding.

| Resource | Default groups | Optional groups |
|---|---|---|
| `module` | `parse` | `timing`, `contexts` |
| `instance` | `lifecycle`, `restarts` | `duration`, `hooks` |
| `channel` | `buffer`, `traffic`, `pending` | `wait`, `residence` |
| `volume` | `io` | `timing` |
| `database` | `open`, `requests` | `statements` |
| ONNX `model` | `inference` | `queue` |

When the exporter is enabled, resources without bindings contribute their default groups to `system`.

## JS API

```js
const registry = Metric.get("jobs");
const done = registry.intCounter("done_total", {
    help: "Jobs completed by this worker",
});
done.inc();
console.log("Completed", done.get());
```

Run `spore serve` and look for `Completed 1`. Matching declarations in the same registry use the same series. A named registry survives instance restarts within the process.

### Choose a registry

| Call | Result |
|---|---|
| `Metric.get(id)` | The named registry or the shared `"system"` registry |
| `Metric.createRegistry({prefix?, constLabels?} = {})` | An isolated in-memory registry |
| `Metric.capabilities()` | Support flags for `protobuf`, `push`, `process`, and `coarseTimer`. The last two require Linux. |

### Create and update a series

Call a factory as `registry.counter(name, options)`. The same parameters apply to gauges and histograms.

| Name | Type | Required | Default | Description |
|---|---|---|---|---|
| `name` | string | Yes | — | Series name |
| `options.help` | string | Yes | — | Human-readable description |
| `options.namespace`, `options.subsystem` | string | No | Unset | Name components |
| `options.constLabels` | object | No | Empty | Fixed string labels |
| `options.labelNames` | string array | No | Empty | Ordered variable label names |

| Factory | Operations |
|---|---|
| `counter`, `intCounter` | `inc()`, `incBy(delta)`, `get()`, `reset()`. Increments must be nonnegative. |
| `gauge`, `intGauge` | `set(value)`, `get()`, `inc()`, `dec()`, `add(delta)`, `sub(delta)` |
| `histogram` | `observe(value)`, `getSampleCount()`, `getSampleSum()`. Supply strictly increasing finite `buckets` or use `Metric.defaultBuckets()`, `Metric.linearBuckets(start, width, count)`, or `Metric.exponentialBuckets(start, factor, count)`. |

Integer counters use `u64` and integer gauges use `i64`. They accept an in-range `bigint` or safe integer and return `bigint` from `get()`. Other counters and gauges default to `f64` and support `valueType`. Use `snapshot()` to copy a scalar sample.

A nonempty `labelNames` list returns a vector. Select a series with `labels({stream: "camera"})` or an array of values in declaration order. Use `remove(labels)` for a series and `reset()` for the vector.

### Measure and collect

- `histogram.startTimer()` returns a timer. Call `stop()` once to observe elapsed seconds or `discard()` to skip recording. `histogram.time(fn)` also measures failures and waits for returned promises.
- `counter.local()` and `histogram.local()` buffer updates in one instance. Call `flush()` to publish. Set `flushIntervalMs` to check for a due flush on each update. Local vectors support `labels`, `remove` and `flush`. Local histograms can discard buffered values with `clear()`. Normal completion flushes remaining updates. An uncaught exception discards them.
- `registry.pullingGauge(name, options, fn)` reads a number from a synchronous callback. `registry.collector({descriptors, collect})` registers a custom collector. JS callbacks run in the owning instance and are removed when it stops.
- `await registry.gather()` returns metric families. Use `Metric.encode(families, "text")` for a string or `"protobuf"` for bytes. `Metric.contentType(format)` provides the corresponding MIME type.
- `await registry.push({job})` sends a snapshot to the configured Pushgateway. The default `replace` mode uses PUT. Use `mode: "add"` for POST. A platform support flag does not configure a destination.

On Linux, pass `{coarse: true}` to `startTimer` or as the second argument of `time` for a coarse clock. Check `Metric.capabilities().coarseTimer` before using it.

### Collectors and export

Use `registry.register(collector)` and `registry.unregister(collector)` to manage existing application collectors. Repeated explicit registration fails. On Linux, `registry.process({pid, namespace})` can collect a specific process. Omit the options for Spore itself.

A custom collector declares descriptors with `name`, `help` and optional `labelNames` and `constLabels`. Its synchronous `collect` callback returns families with `name`, `help`, `type` and `metrics`. Each sample has `labels` and optional `timestampMs`.

| Family type | Sample fields |
|---|---|
| `counter`, `gauge`, `untyped` | `value` |
| `histogram` | `count`, `sum`, `buckets` with `upperBound` and `cumulativeCount` |
| `summary` | `count`, `sum`, `quantiles` with `quantile` and `value` |

Use `collector.describe()` to inspect descriptors and `await collector.collect()` for one collector's families. Explicit collection rejects on a JS collector error. The HTTP exporter returns available families and reports skipped collectors in `spore_scrape_collector_errors`. Request `/metrics` for the system registry or `/metrics?registry=jobs` for the example above. A missing or private registry gives HTTP 404. Empty or repeated registry parameters give HTTP 400.

To push a subset, pass either `collectors` or prepared `families` alongside `job`. A named registry adds `spore_registry`. For host grouping, pass `grouping: Metric.hostnameGroupingKey()` to include an `instance` label. A push requires [a configured destination](../../config.md#system-metrics).

### Permissions and errors

Enable `metric` when limiting capabilities. A named registry requires `write` to create or update a metric and `read` to inspect or export values. A local registry has no separate grant. Missing or hidden registries raise `ReferenceError`. Denied operations can raise `AccessDeniedError` (`ACCESS_DENIED`). An incompatible definition of an existing metric fails. Keep help and label definitions consistent across instances.

## See also

[Runtime](index.md) · [Monitoring](../../operations/monitoring.md) · [Access](access.md) · [Exporter settings](../../config.md#system-metrics)
