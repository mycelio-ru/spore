<picture>
  <source media="(prefers-color-scheme: dark)" srcset="asset/mycelio-dark.svg">
  <img src="asset/mycelio-light.svg" alt="Mycelio" width="288">
</picture>

# Spore

Spore runs JavaScript modules in a Rust process. You describe the resources, connections, and number of running instances in TOML. You write the code that handles each message, request, or frame in JavaScript.

[Install Spore](installation.md) · [Run Hello World](getting-started.md) · [Browse the built-in APIs](modules/index.md)

## How a project runs

A **module** names a JavaScript entry file. An **instance group** selects a module and supplies its settings. Each **instance** runs that code in its own JavaScript context.

![The workers group starts two instances of worker.js.](asset/instance-group.svg)

For example, define `worker.js` once and run two copies with the same settings. In the following configuration, `workers` names the group. The runtime assigns a separate ID to each run.

```toml
[logging]
level = "info"

[[module]]
name = "worker"
entrypoint = "worker.js"

[[instance]]
id = "workers"
module = "worker"

[[instance.scheduler]]
min = 2
max = 2
```

Save `console.log("Ready")` in `worker.js` beside the configuration and run `spore serve`. You should see two lines containing `Ready`. Each instance finishes after logging. The server stays up until you stop it with Ctrl+C.

To pass work between instances, declare a channel and let one instance send a message while another waits to receive it. The [producer and consumer guide](guides/producer-consumer.md) runs both on one worker thread.

## Find your next step

| I want to… | Read |
|---|---|
| Run a project or generate shell completions | [Command line](cli.md) |
| Understand imports, scheduling, and restarts | [Execution engine](engine.md) |
| Connect resources by ID or check a default | [Configuration](config.md) |
| Look up a method or choose a capability | [Built-in APIs](modules/index.md) |
| Serve HTTP requests or open a WebSocket | [Networking](modules/network/index.md) |
| Process a file or query records | [Storage](modules/storage/index.md) |
| Choose a binary or numerical representation | [Data representations](modules/data/index.md) |
| Run a local model or send a chat request | [Inference](modules/inference/index.md) |
| Capture frames, edit images or play audio | [Media](modules/media/index.md) |
| Replay recordings or build a DSP plugin | [Signal processing](modules/signal/index.md) |
| Run a task with tools and memory | [Agents](modules/agents/index.md) |
| Try a working project | [Guides](guides/index.md) |
| Choose queue sizes, permissions or retry policies | [Design recommendations](best-practices/index.md) |
| Deploy, monitor or troubleshoot a service | [Operations](operations/index.md) |
| Find versioned documentation or publish a release | [Releases](operations/releases.md) |
| Check what a term means | [Glossary](glossary.md) |

These pages track `main`.
