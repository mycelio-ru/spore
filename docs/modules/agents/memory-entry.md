# MemoryEntry

Use an entry to store one fact and its revisions. Keys can repeat. Keep the entry ID and version when you need to update the exact fact you read.

## Create and read

Declare [memory](memory.md#configuration) named `notes` and give the caller `memory`, `read` and `write`.

```js
const notes = Memory.get("notes");
const draft = MemoryEntry.builder()
    .setKey("hours")
    .setContent({ open: 9, close: 18 })
    .setTags(["warehouse"])
    .build();

const saved = await notes.entries.create(draft);
console.log(notes.entries.get(saved.id).content.open);
const hours = notes.entries.find({ key: "hours", filter: e => e.kind === "semantic" });
```

`entries.create` returns a new ID at version 1. `setContent` requires a string or JSON value, including `null`. Optional setters are `setKey`, `setKind` (default `"semantic"`), `setTags` (strings), `setMetadata` (object), `setImportance` (default 1) and `setExpiresAt` (Unix milliseconds).

`get(id)` and `find({key, filter})` are synchronous and read current versions. A missing or hidden ID throws `ReferenceError`. Spore applies the exact key before your synchronous boolean filter. You can omit either option. Persistent fields are read from storage on access. Missing `key` and `expiresAt` return `undefined`.

## Search

Supplying `query` or `relatedTo` makes `find` asynchronous. Start with a task bound to `notes`.

```js
const entries = task.memory.get("notes").entries;
const matches = await entries.find({
    query: "warehouse hours",
    mode: "fulltext",
    filter: entry => entry.tags.includes("warehouse"),
    threshold: 0.25,
    limit: 5
});
```

| Mode | Matching |
|---|---|
| `text` (default) | Case-insensitive substring in content or its JSON representation |
| `fulltext` | All words in any order, including nested JSON values |
| `vector` | Similarity of query and content embeddings, scored as `(1 + cosine) / 2` |
| `hybrid` | Average of vector and full-text scores. Missing word matches contribute zero. |

Use a nonempty trimmed query. Exact text matches score 1, prefixes 0.75, other substrings 0.5 and word-only matches 0.25. Equal scores prefer older entries, then ID. `threshold` is inclusive from 0 to 1, default zero. A nonnegative `limit` applies after filtering and version checks. Omit it for all matches.

> [!IMPORTANT]
> For vector and hybrid searches the [embedding model](../inference/embeddings.md) receives the query and nonempty current content in the selected scope without a compatible cached vector. An exact `key` narrows this set. A filter, score cutoff or positive result limit only affects returned entries. An empty scope or `limit: 0` skips inference.

Grant `read` and model `run`. Revocation can reject with `ACCESS_DENIED`. Missing vector support gives `MEMORY_SEARCH_UNAVAILABLE`. Check the configured model and stored vectors on `MODEL_EMBEDDING_DIMENSION_MISMATCH`. Scratch space supports text mode only.

## Relations

Connect entries within one scope. Both IDs survive later content changes.

```js
const { entries, relations } = task.memory.get("notes");
const city = name => entries.create(
    MemoryEntry.builder().setKey("home.city").setContent(name).build()
);
const previous = await city("Denver");
const current = await city("Austin");
const link = await current.relate(previous, { type: "supersedes" });

const outgoing = relations.find({ filter: r => r.from === current.id });
const replaced = await entries.find({
    relatedTo: current.id, relation: "supersedes", direction: "out"
});
console.log(replaced[0].content); // Denver
await relations.get(link.id).delete();
```

`relations.create({from, to, type})` accepts IDs. `entry.relate(other, {type})` accepts an entry. Await either to get `id`, `from`, `to`, `type`, `createdAt` and optional `source`. Use a nonempty type. `relations.get` and `relations.find` are synchronous. `link.delete()` removes only the relation.

`relatedTo` selects distinct current neighbors ordered by creation time and ID. Filter by exact `relation` and `direction` (`in`, `out` or default `both`), `key`, `filter` or `limit`. Omit `query`, `mode` and `threshold`. No model call is made.

A `supersedes` cycle gives `MEMORY_RELATION_CYCLE`. `contradicts` retains both facts. Missing endpoints or repeated deletion give `MEMORY_RELATION_NOT_FOUND`. Cross-scope objects cause `TypeError`. Read with `read`, create with additional `write` and remove with additional `delete`. Task changes require a `read-write` binding.

## Versions

```js
const entries = Memory.get("notes").entries;
const initial = await entries.create(MemoryEntry.builder().setContent({ close: 18 }).build());
const corrected = await initial.update({ close: 19 });
const [original] = corrected.versions.find({ filter: v => v.version === 1 });
const restored = await original.restore();
console.log(restored.id === initial.id, restored.version, restored.content.close); // true 3 18
```

`update(content)` replaces the full content and preserves other attributes, sources and attachments. `versions.find({filter})` returns history in ascending order. `restore` appends a copy. Both operations require `write` and return a fresh handle. `createdAt` records the original time and `updatedAt` the version time.

Update only the current version. A restore checks whether the current version changed after you retrieved history. On `MEMORY_VERSION_CONFLICT` reread and compare before changing the entry again.

`await entry.pin()` and `await entry.unpin()` require the current version, `read` and `write`. They change `pinned` for all versions without incrementing the number.

`await entry.delete()` additionally requires `delete` and removes all versions, embeddings and relations. Neighboring facts and attached files remain. Pinned entries give `MEMORY_ENTRY_PINNED`. Repeated deletion or a later update gives `MEMORY_ENTRY_NOT_FOUND`.

## Sources and attachments

In a writable task with a persistent [artifact](artifact.md) named `report`, link a note to both the source message and a file version.

```js
const [message] = task.messages.find();
const report = task.artifacts.get("report");
const saved = await task.memory.get("notes").entries.create(
    MemoryEntry.builder()
        .setContent("Report reviewed")
        .setMessageId(message.id)
        .setArtifacts([report])
        .build()
);
console.log(saved.source.messageId, saved.artifacts[0].version);
```

`source` identifies the executor (owner before assignment), `contextId` and `taskId`. Use `setMessageId` only for a public message from the same task. Direct resource writes have no task source. `setArtifacts` retains exact versions in order. The read-only `artifacts` array stays unchanged when new versions appear. Linked versions are protected from deletion. Temporary volume files cannot be linked.

Reading source information or nonempty attachments requires `agent` and a fresh access check on the referenced objects. A hidden message or deleted task can give `ACCESS_DENIED` for `source` while the note remains readable.

## See also

[Agents](index.md) · [Memory scopes](memory.md#bind-a-resource-to-an-agent) · [Versioned artifacts](artifact.md)
