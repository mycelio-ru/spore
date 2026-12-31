<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/asset/mycelio-dark.svg">
  <img src="docs/asset/mycelio-light.svg" alt="Mycelio" width="288">
</picture>

# Spore

Spore is a Rust runtime for JavaScript applications. Define modules, instance groups, channels, and resources in TOML. Write the application logic in JavaScript. You can run a pair of workers, handle HTTP requests, process media, or connect an agent to models and tools.

**[Install Spore](docs/installation.md)** · **[Run Hello World](docs/getting-started.md)** · **[Read the documentation](docs/index.md)**

## Explore the project

- [Send jobs between two instances](docs/guides/producer-consumer.md) on one worker thread.
- [Understand the engine](docs/engine.md) and how it schedules and restarts instances.
- Look up [CLI commands](docs/cli.md), [configuration](docs/config.md), or [built-in APIs](docs/modules/index.md).
- [Browse the example projects](examples/README.md) or [build Spore from source](docs/installation.md#build-from-source).

Documentation tracks `main`. See [GitHub Releases](https://github.com/mycelio-ru/spore/releases) for versioned binaries and the rolling `latest` build.
