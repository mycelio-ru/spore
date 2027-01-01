<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/asset/mycelio-dark.svg">
  <img src="docs/asset/mycelio-light.svg" alt="Mycelio" width="288">
</picture>

# Spore

[![Latest release](https://img.shields.io/github/v/release/mycelio-ru/spore)](https://github.com/mycelio-ru/spore/releases/latest)
[![CI on main](https://img.shields.io/github/actions/workflow/status/mycelio-ru/spore/build.yml?branch=main&label=CI)](https://github.com/mycelio-ru/spore/actions/workflows/build.yml?query=branch%3Amain)
[![License](https://img.shields.io/github/license/mycelio-ru/spore)](LICENSE)
[![Context7 documentation](https://img.shields.io/badge/docs-Context7-0284c7)](https://context7.com/mycelio-ru/spore)

Spore is a runtime for building autonomous applications and AI agents, with a focus on edge AI.

Spore runs JavaScript modules in isolation, processes streaming data, and connects applications to local and cloud-based AI models, hardware, and external services. You build application logic from independent components that communicate with one another. Spore’s native Rust core handles resource-intensive operations.

Spore is designed for robotics, industrial automation, intelligent video analytics, and multi-agent applications.

**[Documentation](docs/index.md)** · **[Guides](docs/guides/index.md)** · **[Module reference](docs/modules/index.md)**

## Install Spore

On Linux and macOS, run these commands to install the latest stable release in `$HOME/.local/bin` without `sudo`. You need `curl`, `tar`, `jq`, and either `sha256sum` or `shasum`.

```sh
curl -fsSL https://raw.githubusercontent.com/mycelio-ru/spore/main/hack/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
spore --version
```

See the [installation guide](docs/installation.md) for system requirements, version selection and building from source.

## Run Hello World

The [Hello World project](examples/projects/hello-world/) sets `recipient = "World"` in [config.toml](examples/projects/hello-world/config.toml). The [JavaScript module](examples/projects/hello-world/src/main.js) reads that value from the running instance.

```js
const recipient = Instance.getVar("recipient");
console.log(`Hello, ${recipient}!`);
```

From the repository root, run the example.

```sh
spore serve --config examples/projects/hello-world/config.toml
```

Look for `Hello, World!` and `Instance completed` in the logs. Press **Ctrl+C** to stop the server. You can also [create the project from scratch](docs/getting-started.md).

## Explore the project

- [Send jobs between two instances](docs/guides/producer-consumer.md) on one worker thread.
- [Understand the engine](docs/engine.md) and how it schedules and restarts instances.
- Look up [CLI commands](docs/cli.md), [configuration](docs/config.md), or [built-in APIs](docs/modules/index.md).
- [Design an application](docs/best-practices/index.md) or [deploy and monitor a service](docs/operations/index.md).
- [Browse the example projects](examples/README.md) or [build Spore from source](docs/installation.md#build-from-source).

Documentation tracks `main`. See the [changelog](CHANGELOG.md) for release history and [GitHub Releases](https://github.com/mycelio-ru/spore/releases) for versioned binaries.
