# Data representations

A file read returns mutable bytes. A message can carry an immutable buffer. A model expects numbers with a particular shape. Choose the representation that matches the next operation.

| Task | API | Example |
|---|---|---|
| Keep a snapshot of binary data | [Bytes](bytes.md) | Save the visible part of a reused input buffer. |
| Exchange structured metadata | [Codec](codec.md) | Encode an array of job IDs as UTF-8 JSON. |
| Rearrange numeric input | [Tensor](tensor.md) | Change the order of axes before a model call. |

In [file processing](../../guides/file-processing.md), `Codec.marshal([1, 3])` creates immutable `Bytes`. Pass that buffer directly to a [message field](../messaging/message.md) or call `toUint8Array()` to write it to a [file](../storage/file.md). Converting the same array of IDs to a tensor would give you numeric elements with a shape. A JSON decoder would have no way to recover that shape from the raw tensor storage.

All three APIs run synchronously. No named resource or permission is needed to transform data already in the current context. Access to the source and destination is checked separately.
