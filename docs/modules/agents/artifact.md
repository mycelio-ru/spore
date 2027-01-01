# Artifact

Use an artifact to keep a file or structured result independently of a message. A name identifies a series within one conversation. A version identifies the exact bytes you want to pass to another task.

## Create a version

The `agent` capability provides `Artifact`. In strict mode grant `view` on the owner for reading and add `emit` for JS publication.

```js
const agent = Agent.get("clerk");
const context = agent.contexts.create(Context.builder().build());
const initial = await context.artifacts.create(
    Artifact.builder()
        .setName("report.json")
        .setData({sku: "A-17", quantity: 12})
        .setMetadata({warehouse: "main"})
        .build()
);
const updated = await initial.update({sku: "A-17", quantity: 10});
const restored = await initial.restore();
console.log(initial.version, updated.version, restored.version); // 0 1 2
console.log((await updated.json()).quantity); // 10
console.log((await initial.latest().json()).quantity); // 12
```

`context.artifacts.create` works before the first turn. This version has no `taskId`. `task.artifacts.create` publishes to both collections while the task is open, including in `created`. It emits an `artifact` event with action `created` or `restored` and a reference. Contents and custom metadata stay with the version. Publishing during generation or a database transition can give `TASK_INVALID_STATE`.

`update(data)` writes fresh data. `restore()` copies the selected version forward. Both keep the original collection, name, MIME type and metadata. Writing through a closed task gives `TASK_CLOSED`. Make a separate context version with `setData(await original.read())` and `setMimeType(original.mimeType)` if needed.

## Sources and reads

Set a nonempty name and exactly one source. Optional `setMetadata` takes a JSON object. Override the inferred type with `setMimeType`.

| Source | Default MIME type | Read |
|---|---|---|
| `setData("hello")` | `text/plain` | `await version.text()` |
| `setData({count: 1})` | `application/json` | `await version.json()` |
| `setData(bytes)` or a `Uint8Array` | `application/octet-stream` | `await version.read()` |
| `setData(image)` | `image/jpeg` | `await version.image()` with the `image` capability |
| `setFile(file)` | `application/octet-stream` | `await version.read({offset: 0, length: 64})` |

`setData` snapshots the value immediately. `setFile` copies a [volume file](../storage/file.md) during `create` and requires `volume` and `read` on the source.

```js
const instructions = await context.artifacts.create(
    Artifact.builder()
        .setName("instructions.pdf")
        .setFile(Volume.get("documents").get("instructions.pdf"))
        .setMimeType("application/pdf")
        .build()
);
```

`get(name)` returns the newest visible version in a collection. Use `get(name, {version: 0})` for a specific one. Missing versions throw `ReferenceError`. `find({filter})` returns versions in publication order. Use `previous()`, `next()`, `latest()` or `versions.find({filter})` across the same name in the context. Missing neighbors are `undefined`.

Each version carries `id`, `name`, `version`, `pinned`, `contextId`, optional `taskId`, `metadata`, `createdAt`, `size` in bytes, `mimeType` and a SHA-256 `checksum`. A failed integrity check gives `ARTIFACT_CORRUPT`.

## Task inputs

```js
const file = context.artifacts.get("report.json", {version: 0});
const request = Task.builder().setMessage("Read the report.")
    .setArtifacts([file]).build();
const review = agent.tasks.create(request);
```

Each call replaces the selection. Use `[]` to clear it. Supply real versions with unique name and version pairs. Invalid entries raise `TypeError`. Spore checks `view` at selection and registration. A version deleted between them gives `ARTIFACT_DELETED`. Registration protects the input until termination.

Inputs stay at their source. They are separate from task outputs, do not propagate to children and do not enter the model prompt automatically. Read them with `input: true` in the tools below or [a local handler](tool.md#read-an-artifact). Reading through a tool can put the data in the journal. [Remote transfer](a2a.md#send-versions) requires an explicit recipient.

## Built-in tools

List the desired names in `agent.tools`. Both initiator and executor need `view` and `call` on each. Publication also requires `view` and `emit` on the owner. Deletion requires `view` and `delete`.

| Tool | Example arguments | Result |
|---|---|---|
| `artifact_create` | `{"artifact":"report.json","data":{"count":12}}` | New ID and version. Strings become UTF-8 text, other data becomes JSON. |
| `artifact_list` | `{"offset":0,"limit":10}` | Task outputs and explicit inputs, marked `input: true` |
| `artifact_info` | `{"artifact":"report.json","version":0}` | Size, MIME type, checksum, metadata and identity |
| `artifact_read` | `{"artifact":"report.json","version":0,"input":true}` | A text chunk |
| `artifact_publish` | `{"artifact":"report.json","version":0}` | Select this task's result for an [A2A response](a2a.md#publish-results) |
| `artifact_delete` | `{"id":"f43b3a5a-1e9d-44da-aed4-a4c310b88287"}` | Delete an available version by UUID in this context |

Use the returned version number. Earlier tasks may already have used zero. `artifact_list` accepts an exact `artifact` filter and a limit of 1–100, default 20. Continue with `offset` set to `nextOffset` until it is `null`. A single item or metadata response exceeding the budget gives `TOOL_RESULT_TOO_LARGE`.

A delegated executor cannot delete versions. Read-only policy excludes creation, publication and deletion. Disabling open-world tools excludes publication. Disabling destructive tools excludes deletion.

## Large results

When a result exceeds `max_tool_result_size`, Spore can save the original in `task.artifacts` and send a reference to the model. The `truncate` strategy also considers the remaining [window](context.md#context-window). With `error`, window overflow can still cause `CONTEXT_OVERFLOW`. Check the original with JS.

```js
for (const event of task.events.find({filter: e => e.type === "toolResult"})) {
    const ref = event.data.result;
    if (!ref?.truncated) continue;
    const original = task.artifacts.get(ref.artifact, {version: ref.version});
    console.log(original.metadata.callId, await original.text());
}
```

`size` counts original bytes. `preview` can end mid-JSON. For `artifact_read`, start at byte `offset` zero and request `length` of 4–4,096 bytes (default 4,096). Follow `nextOffset` until `null`. Invalid UTF-8 boundaries give `TOOL_INVALID_ARGUMENTS`. Other errors include `ARTIFACT_NOT_FOUND` and `ARTIFACT_NOT_TEXT`.

The original counts against both per-version and total storage limits. Exceeding them gives `STORAGE_LIMIT`. Oversized sensitive results are withheld with `TOOL_RESULT_TOO_LARGE`. Direct calls bypass this shortening. `afterTool` sees the original subject to sensitive-data rules.

## Persistence

```toml
[agent.artifacts]
persist = true
volume = "state"
max_versions = 3
max_count = 100
ttl = "7d"
```

By default `persist = false`. Enable it for a durable volume index. Choose a writable agent volume or `[runtime].artifact_volume`. Keep index and bytes together on trusted storage with a single writer. Spore ignores unindexed files. A temporary agent has no independent persistent index.

With system storage and a named volume, Spore can restore versions even without a volume index. The database stores metadata, numbering and events while the volume stores the bytes. Without system storage, enable the index and [task recovery](task.md#recovery) to retrieve versions through restored tasks.

For access across restarts keep a stable group ID with `max = 1` and current grants. Ambiguous publication can fail with `ARTIFACT_INITIATOR_UNSUPPORTED`. Restored contexts keep sequence counters, pin state and original expiration times. Check storage and index consistency on `ARTIFACT_INDEX_FAILED`.

## Retention

Optional positive `max_versions` applies per name in a context. `max_count` covers all versions of an owner. `ttl` starts at publication. Cleanup checks roughly every second. Pinned versions, unfinished outputs, active inputs, busy reads and database references from retained notes can delay removal. They still consume `max_storage_size`. Leave space for a new version before cleanup.

Use `version.pin()` and `version.unpin()` with `manage`. Pinning protects against automatic cleanup only. With `delete`, use `await version.delete()` for one version, `await context.artifacts.delete("report.json")` for a name or `await context.artifacts.clear()` for the entire context.

A busy selection fails with `ARTIFACT_IN_USE` before deletion. A storage failure (`ARTIFACT_DELETE_FAILED`) can leave a partially deleted set. Numbers are never reused. Old handles can give `ARTIFACT_DELETED`.

## See also

[Agents](index.md) · [Tool results](tool.md) · [Sending versions over A2A](a2a.md#send-versions)
