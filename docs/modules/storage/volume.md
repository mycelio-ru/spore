# Volume

A volume gives files a common root. Use its ID in JavaScript so that changing a directory only requires editing the configuration.

## Configuration

The [file processing project](../../../examples/projects/file-processing/) uses two directories.

```toml
[[volume]]
id = "source"
path = "./asset"
read_only = true

[[volume]]
id = "results"
path = "./output"
```

| Name | Type | Required | Default | Description |
|---|---|---|---|---|
| `id` | string | Yes | — | Unique, nonempty volume name |
| `path` | string | Yes | — | Nonempty root directory. Relative paths start at the configuration directory. |
| `backend` | string | No | `"fs"` | POSIX filesystem, the only supported backend |
| `read_only` | boolean | No | `false` | When true, the root must exist and writes fail. Otherwise Spore creates missing directories. |

Attach [resource metrics](../runtime/metric.md#resource-metrics) with `[[volume.metrics]]`. Enable the `volume` capability if you restrict the module's APIs.

## JS API

Replace `src/main.js` in a copy of the project with this example. It prints `jobs.json`.

```js
const source = Volume.get("source");
const files = source.find({ filter: file => file.path.endsWith(".json") });
for (const file of files) {
    console.log(file.path);
}
```

| Call | Result |
|---|---|
| `Volume.get(id)` | A configured volume selected by its string ID. |
| `volume.get(path)` | A [file handle](file.md) for a relative string path. The file may be created later. |
| `volume.find(options?)` | An array of regular files, including those in subdirectories. Omit `options.filter` to include every file. |

All three calls are synchronous. `find` walks the directory tree before applying the optional `filter(file)` in your JS context. The predicate must return a boolean. In the worker pool, another instance can use the thread while the filesystem walk is pending. Sort the results by `file.path` if your processing order matters.

### Paths and permissions

Use `/` between path segments, as in `reports/latest.json`. Empty segments, `.`, `..` and NUL are invalid, so absolute paths and trailing slashes are invalid too. Spore refuses to follow symbolic links inside a volume.

With [strict access](../runtime/access.md), grant `list` on `volume:source` for enumeration. Reading a known path needs `read` and writing it needs `write`. A worker can read a known file without listing the directory.

## Errors

| Exception | What to check |
|---|---|
| `ReferenceError` | The volume is unknown or hidden. Check the ID and grants. |
| `TypeError` | Pass a valid relative path and a synchronous boolean filter. |
| `AccessDeniedError` (`ACCESS_DENIED`) | A required grant is missing or was revoked during enumeration. Discard partial work and check the caller's grants. |
| `Error` | Directory traversal failed. Check the root and filesystem permissions. |

A predicate that throws stops the call and propagates its exception.

## See also

[Storage](index.md) · [File](file.md) · [File processing](../../guides/file-processing.md)
