# Logging

Start with the group and run ID. A group can launch several instances, and each retry gets a new ID. Keep the timestamp and log target when routing output to a log collector.

## Set the filter

Use the existing [logging table](../config.md#logging). Start at `info` to see lifecycle events and `console.log`. To investigate the runtime, temporarily increase detail for its target.

```toml
[logging]
level = "info,runtime=debug"
```

Capture both process output streams so that startup errors are visible even if logging has not initialized. Under the [user service](deployment.md#run-a-systemd-user-service), inspect the unit journal. For a foreground test run `spore serve` from [Hello World](../../examples/projects/hello-world/).

## Trace one attempt

| Log fragment | What it establishes |
|---|---|
| `Starting server` | Initialization has begun. Listeners can still fail to bind. |
| `Starting instance` | Record the group and `InstanceId` for this attempt. |
| `Hello, World!` | This example reached its [console call](../modules/runtime/console.md). |
| `Instance completed` | The run finished normally. Check the application's output too. |
| An error with `retry=true` | Spore scheduled another attempt with a new run ID. |
| An error with `retry=false` | No further retry for this attempt. Inspect its cause and restart policy. |
| `Runtime idle` | The runtime has no current instance work. Check the preceding outcomes before reporting success. |

## Reproduce a failed run

In a temporary copy of Hello World, replace `src/main.js` and append the scheduler settings to the last group in `config.toml`.

```js
throw new Error("Missing test input");
```

```toml
[[instance.scheduler]]
min = 1
max = 1

[instance.scheduler.restart]
policy = "on_failure"
delay = "100ms"
max_retries = 1
```

Start the copy. Look for two attempts, first `retry=true` and then `retry=false`, followed by `Runtime idle`. Stop with Ctrl+C. Restore the original entry point and verify that one attempt completes. See [retry design](../best-practices/error-handling.md) before enabling retries for operations that change external data.

## Add application context

In a handler, log a stable job ID and stage that you can match to its output. For example, the [consumer](../guides/producer-consumer.md#srcconsumerjs) prints each processed job ID before the queue drains. Avoid recording full request bodies, tokens or tool arguments. A [sensitive tool](../modules/agents/tool.md#sensitive-calls) cannot redact your own log output.
