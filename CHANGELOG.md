# Changelog

## Unreleased

- Only version tags publish GitHub releases. Merges into `main` still produce build artifacts in Actions.
- The installer selects the highest compatible stable version by default and reports an error if none is available.

## [0.1.0](https://github.com/mycelio-ru/spore/releases/tag/v0.1.0) — 2027-01-01

The first versioned Spore release includes binaries for Linux and macOS on x86-64 and ARM64.

### Features

- Run isolated JavaScript modules with TOML-defined instance groups, channels, resource permissions and metrics.
- Connect applications to HTTP and WebSocket services, files, databases, media streams and signal devices.
- Run ONNX inference and build agents with chat models, tools, memory, task recovery, MCP and A2A.

### Installation

- [Install Spore](docs/installation.md) for the current user. The installer verifies the archive checksum and accepts an explicit release tag.

### Documentation

- The [English documentation](docs/index.md) now includes [runnable guides](docs/guides/index.md), [design recommendations](docs/best-practices/index.md) and [operations](docs/operations/index.md).
- The [module reference](docs/modules/index.md) replaces the single API page. Update bookmarks using the [declaration map](docs/config.md#declaration-map) or the [error class index](docs/modules/index.md#error-classes).
- The complete [example configuration](examples/config/config.toml) and its [schemas](examples/config/schemas/) now live under `examples/config/`.
