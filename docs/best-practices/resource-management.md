# Manage resource ownership

## Problem

A pipeline keeps frames alive after a stage completes, or produces an incomplete video when processing fails halfway through.

## Recommendation

Identify the owner of each open session and keep cleanup next to acquisition. Await each operation before reusing mutable state unless the API guarantees an immediate copy. Release references to large objects after their last use.

## Rationale

[File writes](../modules/storage/file.md#ownership-and-concurrency) copy the selected byte range at call time. [Stream blocks](../modules/signal/graph.md#stream-blocks) and messages can retain native storage across stages. Explicitly closed media sessions have a different lifetime from a file path handle.

## Example

Use the [video project](../guides/video-processing.md). Once the reader and writer have been constructed, the processing loop uses nested cleanup so the writer closes even if reader cleanup throws.

```js
try {
    const frame = await reader.grab();
    if (frame !== undefined) await writer.record(frame);
} finally {
    try {
        await reader.close();
    } finally {
        await writer.close();
    }
}
```

Try this in place of the processing loop and its cleanup, retaining the existing setup. Remove the old count log. Use the guide's output inspection to verify that the file contains one frame.

## Trade-offs

Copying bytes frees the upstream buffer sooner but costs memory bandwidth. Passing native objects avoids a copy while extending their lifetime. Bound the number of outstanding references with a [channel](messaging.md) and measure the effect on throughput.
