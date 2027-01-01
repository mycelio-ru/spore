# Write a DSP plugin

A plugin is a native shared library implementing [Spore DSP ABI v1](../../../crates/signal/processor/abi/include/spore_dsp.h). The workspace includes a [Rust SDK](../../../crates/signal/processor/sdk/src/lib.rs) and a [complete gain filter](../../../crates/signal/processor/sdk/examples/gain.rs). Start with that filter when each input frame produces one output frame.

## Build and test the example

Run these commands from the workspace root on Linux with the project's [build dependencies](../../installation.md).

```sh
cargo build --locked -p signal-processor-sdk --example gain
cargo test --locked -p server --test signal_processor sdk_gain_changes_between_blocks_and_resets_after_stop
```

The default debug build produces `target/debug/examples/libgain.so`. The test passes a sample of 0.5 through gains of 1, 2 and −0.5. It checks outputs of 0.5, 1 and −0.25, the frame position, end of stream and the original gain after stop. Use the [processor example](processor.md#configuration) to change the variable from JS.

## Define the contract

Build a Rust library as a `cdylib`. Implement [`Plugin`](../../../crates/signal/processor/sdk/src/plugin.rs) and export the implementation with `signal_processor_sdk::export!(Gain)`. The macro supplies the C entry point `init`.

1. Declare `INPUTS` and `OUTPUTS` as static `SamplePort` lists. The gain filter requires ports `in` and `out`. Each accepts interleaved mono `F32` PCM at 48,000 Hz. Use these exact names in the [graph](graph.md#configuration).
2. Describe immutable creation parameters in `PARAMS` and live controls in `VARIABLES`. Gain exposes a read/write `SPORE_F64` variable. Validate writes before changing state.
3. Return per-instance state from `create(params)`. The gain filter stores a finite multiplier behind a mutex. Read it once per block so one block uses one gain.
4. Implement `run(&self, ports)`. For a one-to-one filter, `ports.process` waits for input, reserves output, runs the closure and publishes the result. It closes the output at EOF.

The core loop in the [gain source](../../../crates/signal/processor/sdk/examples/gain.rs) interprets four bytes per sample in native byte order.

```rust
let (samples, _) = input.bytes().as_chunks::<4>();
let (destinations, _) = output.bytes_mut().as_chunks_mut::<4>();
for (&sample, dest) in samples.iter().zip(destinations) {
    *dest = (f32::from_ne_bytes(sample) * gain).to_ne_bytes();
}
```

For a different output rate, drive the [ports](../../../crates/signal/processor/sdk/src/ports.rs) independently. The [level meter](../../../crates/signal/processor/sdk/examples/level.rs) emits one result per 4,800 input frames. It discards an incomplete window when samples are missing and tracks output position separately.

## Ownership and shutdown

The host owns the bindings and context through `stop`. Stop workers before returning from `stop`. With the raw C interface, keep descriptors and their strings alive, use NUL-terminated UTF-8 and prevent exceptions or panics from crossing the ABI boundary.

A successful `read` or `acquire` transfers one token to the plugin. Release a read token after use. Overwrite every frame you publish because a reused output buffer can contain earlier samples. A successful `publish` consumes the write token. On failure you still own it. Retry when appropriate or release it. Never access a buffer after transferring or releasing its token.

## Errors

| Host status | Response |
|---|---|
| `SPORE_WOULD_BLOCK` | Wait for read, write or buffer availability, then retry. |
| `SPORE_EOF` | Finish pending output and close the output port. |
| `SPORE_CANCELLED` | Release held resources and leave the worker. |
| `SPORE_INVALID_CONFIG`, `SPORE_INCOMPATIBLE_FORMAT` | Check parameters and the declared port modes before starting. |
| `SPORE_INTERNAL_ERROR` | Report the failure through the host diagnostic path and release resources. |

## See also

[Signal processing](index.md) · [Processor variables](processor.md#js-api) · [Stream blocks](graph.md#stream-blocks)
