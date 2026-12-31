# Install Spore

The [release archives](https://github.com/mycelio-ru/spore/releases) cover Linux and macOS on x86-64 and ARM64. Linux binaries target glibc 2.39 or later. Run `getconf GNU_LIBC_VERSION` to check your system. For an older glibc, [build from source](#build-from-source).

## Install a release

The [installer](../hack/install.sh) uses `curl`, `tar`, and either `sha256sum` or `shasum`. It also needs `jq` to select a version automatically.

```sh
curl -fsSL https://raw.githubusercontent.com/mycelio-ru/spore/main/hack/install.sh | sh
"$HOME/.local/bin/spore" --version
```

By default the installer selects the highest stable `vX.Y.Z` with an archive and checksum for your platform. If no such release exists, it uses the rolling `latest` build. It verifies the archive against the published SHA-256 checksum before installing `spore` in `$HOME/.local/bin`. It never requests `sudo` or edits shell profiles.

If your shell cannot find `spore`, run the following command and add it to your shell profile for future sessions.

```sh
export PATH="$HOME/.local/bin:$PATH"
```

Verify with `spore --version`. Then [run Hello World](getting-started.md).

## Choose a version or directory

These docs track `main`. Use the rolling build to follow recent changes or pass a published version tag to reproduce a deployment. An explicit tag skips automatic selection and does not require `jq`.

```sh
curl -fsSL https://raw.githubusercontent.com/mycelio-ru/spore/main/hack/install.sh | sh -s -- latest
```

From a checkout, choose one of these alternatives. Replace `v0.1.0` with an available tag. You need write access to the selected directory.

```sh
./hack/install.sh v0.1.0
SPORE_INSTALL_DIR="$HOME/bin" ./hack/install.sh latest
```

Running the installer again replaces the binary at that path. Restart running services to use the new binary.

## Build from source

Use Rust, Make, [Zig 0.15.2](https://ziglang.org/download/#release-0.15.2), and cargo-zigbuild. Install the native build tools for your platform, such as `build-essential` on Ubuntu or Xcode Command Line Tools on macOS. Make sure `zig` is on `PATH`. The [build workflow](../.github/workflows/build.yml) pins the Rust toolchain.

```sh
cargo install --locked cargo-zigbuild --version 0.25.1
```

On macOS, select the system linker for your target.

```sh
export CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER=clang  # Apple silicon
export CARGO_TARGET_X86_64_APPLE_DARWIN_LINKER=clang   # Intel
```

From the workspace root, build and run the binary directly.

```sh
make build
"target/$(rustc --print host-tuple)/release/spore" --version
```

`make debug` writes a debug build under `target/<target>/debug/`. For an ARM64 Linux build targeting glibc 2.31, use the following commands.

```sh
rustup target add aarch64-unknown-linux-gnu
make build TARGET=aarch64-unknown-linux-gnu GLIBC=2.31
```

The result is `target/aarch64-unknown-linux-gnu/release/spore`. Builds for the same target share one output path across glibc versions.

## Optional dependencies

Hello World and the [messaging example](guides/producer-consumer.md) need only the binary. Install FFmpeg for video workloads, a compatible ONNX Runtime library for local inference, or SoapySDR and a device driver for a live radio source. Spore selects the ONNX provider when it opens the model. For CUDA, set `provider = "cuda"` and supply a [GPU-enabled library](../examples/project/inference/README.md#запуск-на-nvidia).

## Development and releases

Run `make test` from the workspace root to test all crates with the lockfile. The [CI setup](../.github/workflows/build.yml) installs FFmpeg and ONNX Runtime CPU and [generates the test models](../examples/project/inference/README.md). To rebuild documentation diagrams, install D2 and run `make docs`. Commit both the D2 sources and generated SVGs.

In Zed, open the workspace root and use `task: spawn` to select [Spore: Build or Spore: Test](../.zed/tasks.json). To debug a project, set a Rust breakpoint, focus its TOML file, and run [Spore: Debug serve (active TOML)](../.zed/debug.json). The task builds the debug binary and points `target/zed-spore` at it.

| Event | Build workflow |
|---|---|
| Push to any branch | Run workspace tests on Linux x86-64. |
| Merge a pull request into `main` | After tests pass, build all four targets. Update the rolling release and its tag if the commit is still the tip of `main`. |
| Push a tag starting with `v` | Publish a separate versioned release and leave `latest` unchanged. |
| [Run the workflow manually](https://github.com/mycelio-ru/spore/actions/workflows/build.yml) | Build all targets without publishing a release. |

The workflow runs `spore --version` on each target and verifies the checksums of the four `spore-<target>.tar.gz` archives before release. Tag the commit with the corresponding version in `Cargo.toml`. Publishing an existing version tag again fails. The rolling release requires permission to update both the release and the tag.
