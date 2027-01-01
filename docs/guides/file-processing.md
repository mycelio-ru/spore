# Process a file on a volume

[Example project](../../examples/projects/file-processing/)

Build a list of job IDs from a JSON file. The project reads a directory mounted read-only and writes the result to a separate directory. You need Spore and write access to the project directory.

## Separate input from output

Open `examples/projects/file-processing/`. Its `config.toml` names two volumes and starts one instance of `summarize`.

```toml
[logging]
level = "info"

[runtime]
module_dir = "./src"

[[volume]]
id = "source"
path = "./asset"
read_only = true

[[volume]]
id = "results"
path = "./output"

[[module]]
name = "summarize"
entrypoint = "main.js"

[[instance]]
id = "report"
module = "summarize"
```

Spore resolves both volume roots relative to the configuration file. The source directory must already exist. Spore creates `output/` if needed. The JavaScript entry point lives under `src/`, independently of both roots.

## Select ready jobs

The project includes this `asset/jobs.json`.

```json
[
    {"id": 1, "ready": true},
    {"id": 2, "ready": false},
    {"id": 3, "ready": true}
]
```

In `src/main.js`, get a file by its path **inside** the volume. Calling `get("asset/jobs.json")` would look for `asset/asset/jobs.json`.

```js
const input = Volume.get("source").get("jobs.json");
const jobs = JSON.parse(await input.readText());
const ready = jobs.filter(job => job.ready).map(job => job.id);

const output = Volume.get("results").get("ready.json");
await output.write(Codec.marshal(ready).toUint8Array());
console.log("Ready jobs", ready.length);
```

`readText()` decodes UTF-8. `JSON.parse` turns the text into records, and `filter` keeps the first and third jobs. [Codec](../modules/data/codec.md) encodes their IDs as JSON bytes. `write` takes a `Uint8Array`, so convert the immutable buffer before writing.

## Check the result

Run the following command from the project directory.

```sh
spore serve
```

Look for `Ready jobs 2` in the log. When the instance finishes, the server stays up. Press Ctrl+C and inspect the file.

```sh
cat output/ready.json
```

```json
[1,3]
```

Run the project again. The file still contains one array. Each completed write replaces the previous file atomically. If the input contains invalid JSON, parsing fails before the write and a file from an earlier run may still be present. Check the completion log for the current run.

See [Volume](../modules/storage/volume.md) to enumerate input files and [File](../modules/storage/file.md) to read a byte range.
