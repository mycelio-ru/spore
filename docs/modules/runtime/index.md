# Runtime

An instance runs a JavaScript module with the settings of its group. The runtime creates a context for each launch, supplies built-in APIs, and reports what happened when the run ends.

Follow one run of [Hello World](../../getting-started.md). The group `greeters` selects the module `hello`. Its JS code reads `recipient` and writes a greeting. If you start two instances, both see the same initial setting, but each has its own global state.

| When you need to… | Read |
|---|---|
| Choose an entry point, pass inputs, or schedule a restart | [Instance](instance.md) |
| Check a prerequisite before startup or observe a new run | [Startup hooks](hooks.md) |
| Write a message to the server log | [Console](console.md) |
| Identify a caller or check a grant | [Access](access.md) |
| Count events and measure how long work takes | [Metrics](metric.md) |

See the [execution engine](../../engine.md) for scheduling and [capabilities](../index.md#capabilities) for the APIs available in each context.
