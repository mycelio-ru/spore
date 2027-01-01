# Memory

Use memory for facts that should outlive a conversation. A [context](context.md) keeps the turns of one conversation. A memory resource can hold selected facts across tasks and conversations. For short-lived work, use [scratch space](#scratch-space).

## Configuration

Configure the [system database](../../config.md#runtime-database) and declare a resource with a unique, nonempty ID without `*`. The optional limits below show the defaults.

```toml
[[memory]]
id = "notes"

[memory.limits]
max_entries = 100000
max_entry_size = "64KiB"
max_storage_size = "1GiB"
```

Spore creates missing resources at startup and reuses their scopes and versions on later runs. Inactive resources prevent startup. Removing a declaration hides its data from JS while retaining it in the database.

Use the `memory` capability for `Memory` and `MemoryEntry`. Add `agent` to work with tasks. Direct database access is unnecessary. In strict mode `Memory.get("notes")` requires at least one grant on `memory:notes`. Unknown and hidden IDs give `ReferenceError`. Grants include `read`, `write`, `delete`, `manage` and `clone`.

### Bind a resource to an agent

Add the following to an existing local agent. Bind each resource at most once. Grant the initiating code suitable [access](../runtime/access.md) separately.

```toml
[[agent.access.memory]]
id = "notes"
actions = ["read", "write"]

[[agent.memory]]
id = "notes"
scope = "agent"
access = "read-write"
recall = "auto"
max_entries = 5
max_tokens = 512
```

`task.memory.get("notes")` selects one scope. Read `id`, `scope` and `access` to inspect it. Named access requires `view` on the agent and `read` on the memory. A `read-write` binding additionally needs write permission across the initiator, owner and any delegated executor. Operations recheck the executor even on existing handles. The first successful write creates an automatic scope.

| Scope | Who shares entries |
|---|---|
| `shared` | Callers with access to the common collection at `Memory.get("notes").entries` |
| `agent` | Tasks for this agent. A fork reads the source scope. Independent agents have distinct scopes. |
| `user` | Tasks for the authenticated principal. Task metadata cannot select a user. |

For a separate named scope use `notes.scopes.create(id)` with `manage`. Duplicate creation fails. `notes.scopes.get(id)` and `notes.scopes.find({filter})` require `read` and expose only explicitly named scopes. Each has [entries and relations](memory-entry.md).

### Recall

- `manual` (default) leaves retrieval to JS and permitted tools.
- `auto` searches on the initial request and each new `task.send` response. Spore rechecks selected versions after a tool call.
- `always` selects current records before every model request.

Automatic recall works even with `tools = []`. Positive `max_entries` and `max_tokens` constrain the selection per binding. Each record includes memory ID, entry ID, version, key and content. Records enter the prompt whole.

## Background extraction

Add the following to `[[memory]]` to enable extraction from successful tasks. Use a `read-write` binding and a declared [chat model](../inference/llm.md). Extraction is off by default. The trigger and conflict values shown are the supported choices. The instruction is optional. All limits are positive and shown at their defaults.

```toml
[memory.extraction]
enabled = true
model = "chat"
triggers = ["task_completed"]
conflict = "append"
instruction = "Save only explicitly confirmed preferences."

[memory.extraction.limits]
max_tokens = 4096
timeout = "30s"
max_concurrent_tasks = 1
```

Spore sends public user and assistant text to the extraction model. Use `Task.builder().setMetadata({sensitive: true})` to skip extraction for confidential work. Spore cannot infer that ordinary text contains a secret.

`task.wait()` can finish before extraction. Check `task.memory.get(id).entries.find()` later. Extracted entries point to the source user message and duplicate keys add separate entries. Extraction failure leaves the task result unchanged.

## Scratch space

This example uses a local agent. The scratch object needs no database or declaration.

```js
const agent = Agent.get("clerk");
const scratch = Memory.builder().setId("scratch").setMaxEntries(50).build();
const request = Task.builder().setMessage("Compare the results.").setMemory(scratch).build();
const task = agent.tasks.create(request);
const notes = task.memory.get("scratch");

await notes.entries.create(
    MemoryEntry.builder().setKey("stage").setContent("review").build()
);
await agent.run(task).wait();

console.log(scratch.entries.find({ key: "stage" }).map(entry => entry.content));
```

Choose a nonempty ID without `*` that does not collide with a declared memory or accessible snapshot. `setMaxEntries` takes a positive integer, default 100. New entries beyond it give `MEMORY_ENTRY_LIMIT`. Each `build` creates an independent store, even with the same ID. Share the same object between tasks or use `await scratch.clone()` for an independent local copy.

The task sees `scope === "local"` and `access === "read-write"`. Use versions, filters, text search and internal relations. Other search modes give `MEMORY_SEARCH_UNAVAILABLE`. Message and artifact references give `MEMORY_LOCAL_LINK_UNSUPPORTED`.

`setMemory` selects one extra store. It replaces a previous selection and does not propagate to children. Termination closes task-bound handles while the original object remains usable. `Memory.get` cannot open scratch space. A restart loses it. There is no automatic recall. Expose appropriate tools explicitly if the model should read or write. A remote A2A task rejects this binding with `AccessDeniedError`.

## Snapshots

```js
const original = Memory.get("notes");
const copy = await original.clone();
const [hours] = copy.entries.find({ key: "hours" });
if (hours) await hours.update({ close: 21 });
console.log(copy.id, Memory.get(copy.id).entries.find().length);
```

Cloning persistent memory requires `read` and `clone`. A direct clone includes the shared and explicitly named scopes, including empty ones. User and agent scopes stay private. Cloning a task view copies just its scope to the snapshot's shared collection. Participating agents need clone rights too. A read-only binding suffices.

The copy preserves entry and relation IDs, historical versions, expiration, pins, vectors, sources and artifact references. Source permissions still apply. The creating JS context can reopen and change the copy. Passing its ID alone grants no access. You can bind the snapshot temporarily with `setMemory` in that JS context. Edits to the snapshot persist. Use `[[agent.memory]]` for configured resources.

Snapshots remain in the database. Declare the returned ID and grant access to reopen it after restart. On `DATABASE_OUTCOME_UNKNOWN` inspect `memory.cloned_from` and `memory.cloned_at` before retrying. Each successful clone creates a new copy.

## Built-in tools

A binding adds `memory_list`, `memory_get` and `memory_search` unless `tools = []`. Explicitly listed IDs retain their positions. To enable writes list each writer in `agent.tools` and provide a writable scope. Forks inherit read access only. Independent builder copies do not inherit memory bindings or these tools.

Each tool takes `memory`, the ID of an accessible binding. Spore selects the scope. Call the JS [entry API](memory-entry.md) for programmatic access. These tools are unavailable through `Tool.get`.

| Tool | Other arguments | Returns |
|---|---|---|
| `memory_list` | Optional `key`, `offset`, `limit` | Current IDs, versions, creation times and available keys |
| `memory_search` | `query` and optional `mode`, `key`, `threshold`, `offset`, `limit` | Ranked IDs and versions |
| `memory_get` | `id` and optional `version` | Current content and attributes |
| `memory_save` | `content` and optional `key`, `kind`, `tags`, `metadata`, `importance`, `expiresAt` | New `id` and `version` |
| `memory_update` | `id`, `version`, `content` | Updated `id` and `version` |
| `memory_relate` | `from`, `to`, `type` | Relation ID |
| `memory_delete` | `id`, `version` | `{deleted: true}` |

For list and search read `items` and pass `nextOffset` as `offset` until null. Pages default to 20 items from offset zero. Request 1–100 per page, subject to the result budget. Use the returned version for reads and changes. On `MEMORY_VERSION_CONFLICT` reread first. `memory_save` cannot attach sources or files.

Grant initiator and agent `view` and `call` on each tool and `read` on memory. Add `write` for changes, `delete` for removal and model `run` for vector search. Read-only policy excludes all writers. Disabling destructive calls excludes deletion. All memory tools are [sensitive](tool.md#sensitive-calls). Their results still reach the model and can appear in answers. Direct JS changes use memory permissions without tool approvals.

## Quotas and cleanup

Limits apply across all scopes of the resource. Snapshots inherit limits with separate usage.

| Limit | Measurement | Error |
|---|---|---|
| `max_entries` | Records, including pinned records | `MEMORY_ENTRY_LIMIT` |
| `max_entry_size` | One version including metadata, source and file references | `MEMORY_ENTRY_TOO_LARGE` |
| `max_storage_size` | All versions including history | `MEMORY_STORAGE_LIMIT` |

Count UTF-8 bytes of the version's JSON representation. The single-version limit cannot exceed total storage. Updates and restores add versions. Expired and superseded entries leave automatic recall immediately. Manual access remains for at least a day after obsolescence and the last change. Pins and outgoing `supersedes` relations can keep entries longer.

Spore checks at startup and hourly. A write under pressure can evict obsolete records in the same scope. A failed quota check preserves existing entries.

## Forget a user

> [!WARNING]
> `await Memory.get("notes").forgetUser("alice")` permanently removes that user's scope in the configured resource, including pinned entries, versions, vectors, relations and tracked copies in snapshots. Use the exact principal ID without `principal:`. Both strict and permissive modes require explicit `manage` and `delete`.

This releases artifact references. Files, task history, shared and named scopes and independent snapshot entries remain. Old tasks lose the binding and pending extraction can no longer write to it. A new task can recreate the scope. The promise resolves to `undefined` even for missing data. Calling again can remove newly added facts.

## See also

[Agents](index.md) · [MemoryEntry](memory-entry.md) · [Embedding models](../inference/embeddings.md)
