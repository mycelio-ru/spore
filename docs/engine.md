# Execution engine

Spore loads a project from one TOML file. The file names the code to run, the resources that code can use, and the groups that start automatically. Each instance evaluates its module in a separate JavaScript context.

## Load code

Resolve `runtime.module_dir` from the directory containing the configuration. Resolve each `entrypoint` from that module directory. In your entry file, import helpers relative to the importing file.

```js
// src/main.js
import { greet } from "./greet.js";
console.log(greet(Instance.getVar("recipient")));
```

```js
// src/greet.js
export function greet(name) {
    return `Hello, ${name}!`;
}
```

Try these files with the [Hello World configuration](../examples/projects/hello-world/config.toml). The output stays the same. A helper does not need its own `[[module]]` declaration. The loader resolves the actual path and rejects imports outside the module directory, including links that escape it.

An instance runs the module's top-level code. You can use top-level `await`. A configured handler, such as a startup hook, uses a named export instead. Keep modules that expose handlers free of top-level side effects because Spore can evaluate them while validating exports.

## Scheduling

The scheduler creates one launch slot per unit of `min` in each [instance group](modules/runtime/instance.md#scheduling-and-restarts). The default is one. Setting a larger `max` reserves room in the group limit. Queue depth alone does not start additional instances.

The runtime assigns each run an ID and chooses a worker thread. The run stays on that thread. All groups share the pool sized by [instance_threads](config.md#runtime).

A pending channel read can let another instance run on the same thread. A long synchronous loop can delay other instances, timeouts, and shutdown. Use an asynchronous wait such as `await channel.recv()` instead of polling in a busy loop. The [producer and consumer](guides/producer-consumer.md) use one thread to demonstrate this.

## Context and access

Each run has its own JavaScript globals and module state. A variable in one instance cannot coordinate other instances. Use [channels](modules/messaging/index.md) to move data between runs.

The [capability list](modules/index.md#capabilities) controls which APIs the context receives. A group's settings may narrow the module's capabilities and limits. [Permissions](modules/runtime/access.md) control which operations the caller can perform on a particular resource. For example, exposing `Channel` does not by itself grant permission to send to `jobs` in strict mode.

## From startup to shutdown

1. The scheduler issues a run ID. [Startup hooks](modules/runtime/hooks.md) can reject a launch before the instance starts.
2. The runtime prepares the context and parses the entry file. It issues the ready notification before evaluating the entry module. An import or the application code can still fail.
3. The instance finishes when its work completes or fails. The restart policy decides whether to retry. A retry gets a new ID and a fresh context. The group ID and project channels persist.
4. The server keeps running even after all instances have finished. On Ctrl+C, Spore cancels pending starts and signals running instances to stop. A worker thread failure stops the runtime because repeating interrupted operations could duplicate their effects.

See [server shutdown](cli.md#serve) for the difference between workload completion and process exit.
