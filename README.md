<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/asset/mycelio-dark.svg">
  <img src="docs/asset/mycelio-light.svg" alt="Mycelio" width="288">
</picture>

# Spore

Spore is a runtime for building autonomous applications and AI agents, with a focus on edge AI.

Spore runs JavaScript modules in isolation, processes streaming data, and connects applications to local and cloud-based AI models, hardware, and external services. You build application logic from independent components that communicate with one another. Spore’s native Rust core handles resource-intensive operations.

Spore is designed for robotics, industrial automation, intelligent video analytics, and multi-agent applications.

**[Install Spore](docs/installation.md)** · **[Run Hello World](docs/getting-started.md)** · **[Read the documentation](docs/index.md)**

## Explore the project

- [Send jobs between two instances](docs/guides/producer-consumer.md) on one worker thread.
- [Understand the engine](docs/engine.md) and how it schedules and restarts instances.
- Look up [CLI commands](docs/cli.md), [configuration](docs/config.md), or [built-in APIs](docs/modules/index.md).
- [Design an application](docs/best-practices/index.md) or [deploy and monitor a service](docs/operations/index.md).
- [Browse the example projects](examples/README.md) or [build Spore from source](docs/installation.md#build-from-source).

Documentation tracks `main`. Check the [changelog](CHANGELOG.md) for unreleased changes. See [GitHub Releases](https://github.com/mycelio-ru/spore/releases) for versioned binaries and the rolling `latest` build.
