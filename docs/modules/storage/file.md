# File

A file handle stores a volume ID and a relative path. Obtain it from [Volume](volume.md) with `get` or `find`. No separate registration, open call or close call is needed.

## JS API

Try this in a copy of the [file processing project](../../../examples/projects/file-processing/) as `src/main.js`. It writes `output/parts/pair.bin` and prints `parts/pair.bin 30`.

```js
const file = Volume.get("results").get("parts/pair.bin");
const data = new Uint8Array([10, 20, 30]);
const pending = file.write(data.subarray(1));
data.fill(0);
await pending;
const last = await file.read({ offset: 1, size: 1 });
console.log(file.path, last[0]);
```

| Signature | Result |
|---|---|
| `file.path` | Read-only path relative to the volume root |
| `await file.read(options?)` | A `Uint8Array` of up to `size` bytes. At or beyond the end, the result is empty. |
| `await file.readText()` | The entire file decoded as a UTF-8 string |
| `await file.write(bytes)` | `undefined` after successful publication. Creates missing parents. |

| Name | Type | Required | Default | Description |
|---|---|---|---|---|
| `options.offset` | nonnegative safe integer | No | `0` | Starting byte, counted from zero |
| `options.size` | nonnegative safe integer | No | To end | Maximum bytes to read |
| `bytes` | `Uint8Array` | For writes | — | Contents of the new file. For [Bytes](../data/bytes.md), call `toUint8Array()` first. |

### Ownership and concurrency

`write` copies the visible range at call time. You can reuse the array immediately. Await the promise before reading back the file. Publication replaces the whole file atomically. Concurrent writers can overwrite each other's results, so use separate paths for independent jobs.

For large inputs, read bounded ranges and advance by the actual number of bytes returned. Stop when the result is empty. To serve a file over HTTP, [return the handle](../network/http-server.md#responses) and let the transport stream it.

## Errors

Handle the operation inside `try` with `await`. An absent file fails at read time.

| Exception | Cause and recovery |
|---|---|
| `TypeError` | Invalid byte range or wrong write input. Use safe integers and a `Uint8Array`. |
| `AccessDeniedError` (`ACCESS_DENIED`) | Check `read` or `write` on the volume for the current caller. |
| `Error` | Missing file, read-only volume, invalid UTF-8 or filesystem failure. Check the path and mode. Read binary content with `read`. |

## See also

[Storage](index.md) · [Volume configuration](volume.md#configuration) · [File processing](../../guides/file-processing.md)
