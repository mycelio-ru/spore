# Database

Use a named session to read and update SurrealDB records across instances. Spore opens each configured application session before launching workers. A connection failure can therefore prevent startup even if the first worker never uses the database.

## Configuration

Add this declaration to a copy of [Hello World](../../getting-started.md). Use a test database and set `CATALOG_USER` and `CATALOG_PASSWORD` to credentials for a database user with permission to read and update the `job` table.

```toml
[[database]]
id = "catalog"
mode = "external"
endpoint = "ws://127.0.0.1:8000"
namespace = "spore"
database = "catalog"
username = "${CATALOG_USER}"
password = "${CATALOG_PASSWORD}"
```

| Name | Type | Required | Default | Description |
|---|---|---|---|---|
| `id` | string | Yes | — | Unique name for `Database.get` |
| `mode` | string | Yes | — | Use `"external"`. The parser accepts `"embedded"` and its `path` (default `"./data/database"`), but this build cannot open it. |
| `endpoint` | string | External | — | Absolute URL without embedded credentials. Use `ws` or `wss` for live queries, `http` or `https` for dumps. |
| `namespace` | string | No | `"spore"` | Initial namespace |
| `database` | string | No | `"spore"` | Physical database name, independent of `id` |
| `username`, `password` | strings | No | Unset | Supply both or omit both. Use [environment variables](../../config.md). |

Use `[[database.metrics]]` for [resource metrics](../runtime/metric.md#resource-metrics). The separate [system session](../../config.md#runtime-database) has no application ID. Spore applies its internal migrations through that session alone.

### Read retries

The optional `[database.retry]` table below shows the defaults. The system session accepts the same settings under `[runtime.database.retry]`.

```toml
[database.retry]
enabled = true
max_attempts = 3
initial_delay = "50ms"
max_delay = "500ms"
multiplier = 2
jitter = true
```

For repeatable reads that use this policy, `max_attempts` counts the first attempt. Disabling retries allows one attempt. Use positive integers for `max_attempts` and `multiplier`. Delays must be positive and the initial delay cannot exceed the maximum. With jitter enabled, each pause is between half and all of the current delay. Attempts and pauses share one time budget. Do not rely on retries for arbitrary SQL, writes or transactions.

## JS API

Replace `src/main.js` in the configured project with this example. It sets `ready` on the record `job:demo`, then prints `Ready true`.

```js
const db = Database.get("catalog");
const id = DatabaseValue.recordId("job", "demo");
await db.upsert(id).merge({ ready: true });
const job = await db.select(id);
console.log("Ready", job.ready);
```

### Permissions

Enable `database` in the module's [capabilities](../index.md#capabilities). In strict mode assign each required action on `database:catalog` independently.

| Action | Operations |
|---|---|
| `read` | Select, raw reads, health, version, readiness, live selection, export, snapshots and opening a read-only transaction |
| `write` | Create, insert, update, upsert, delete, relate and open a writable transaction. Writes may return record data. |
| `manage` | Arbitrary SQL, even a `SELECT` passed to `query`, live SQL, functions, API routes, import, authentication and session changes |

Derived handles keep the database ID. Transactions check each operation. Commit and cursor advancement recheck the opening permission.

### Sessions

`Database.get(id)` is synchronous. Handles for the same ID share authorization, variables and the selected database across instances. Use `await db.forkSession()` before changing these for one caller. A fork inherits the original state and uses the same connection.

| Call | Behavior |
|---|---|
| `Database.init()` | Create an unconnected client synchronously. |
| `await db.connect(url, options?)`, `await Database.connect(url, options?)` | Connect an initialized client or create an independent client. Both are forbidden in strict mode. |
| `await db.waitFor("connection")`, `await db.waitFor("database")` | Wait for the selected readiness condition. |
| `await db.health()`, `await db.version()` | Check availability or return the server version string. |
| `await db.use({ namespace, database })`, `await db.useDefaults()` | Select either or both names, or restore defaults. Return the resulting namespace and database. |
| `await db.set(name, value)`, `await db.unset(name)` | Set or remove a session variable. |
| `await db.close()` | Release a named or forked handle. Closing the owner of an independent client also shuts down its connection. |

Connection options include `namespace`, `database`, paired `username` and `password`, `capacity`, and a `websocket` object with `readBufferSize`, `writeBufferSize`, `maxWriteBufferSize` and `maxMessageSize`.

Use `await db.signin(credentials)` or `await db.signup(credentials)` as appropriate. For sign-in, root credentials use `{ user, pass }`. Add `ns` for a namespace user and both `ns` and `db` for a database user. Record access uses `{ ns, db, ac, ...params }`. Pass a token string or `{ access, refresh }` to `authenticate` or `refresh`. Use `await db.invalidate()` to end authentication or supply a token to revoke its refresh token.

### Records and queries

A string target identifies a table. Use [DatabaseValue](database-value.md) to identify one record or a range. Calls that send requests return promises. Write builders capture the session and target synchronously and send the write when you call a terminal method.

| Call | Result or effect |
|---|---|
| `select(target)`, `delete(target)` | One record or `undefined` for an ID, an array for a table or range. A table target for `delete` affects the whole table. |
| `selectRaw(target)` | Native result retained by the handle. Read it synchronously with `get()`, `opt()`, `vec()` or `arrayLength()`. |
| `create(target)`, `insert(target)`, `update(target)`, `upsert(target)` | A builder. Finish with `execute()` or `content(data)`. Insert also accepts an array of records. |
| `update(target).merge(fields)`, `upsert(target).merge(fields)` | Change named fields while retaining other fields. |
| `update(target).patch(ops)`, `upsert(target).patch(ops)` | Apply an array of `add`, `remove`, `replace` or `change` operations. |
| `insert(table).relation(edges)`, `relate(from, edge, to, data?)` | Create relations. Supply record IDs in the `in` and `out` fields of edges. |
| `query(sql, params?)`, `queryTyped(sql, params?)` | One result per statement. A failed statement rejects the promise with its zero-based index. |
| `queryStats(sql, params?)` | One entry per statement with `executionTimeMs` and either `value` or `error`. |
| `run(functionName, args?)` | Return a function's result. Pass positional arguments as an array. |

For a parameterized query, bind the record ID separately. The first array element holds the first statement's result. This example follows the upsert above and requires `manage`.

```js
const [rows] = await db.query("SELECT ready FROM $id", { id });
console.log(rows[0].ready);
```

### Transactions and cursors

`await db.beginTransaction(options?)` returns a transaction. Options include `readOnly`, `strict`, `maxStalenessMs` and `isolation` (`"snapshot"` or `"serializable"`). Use the transaction handle for queries, statistics, row streams, record operations and `api()`. `tx.client()` operates **outside** the transaction. `await tx.snapshot()` reads snapshot information.

```js
const tx = await db.beginTransaction();
try {
    await tx.update(id).merge({ ready: false });
    console.log("Inside", (await tx.select(id)).ready);
} finally {
    await tx.cancel();
}
console.log("Outside", (await db.select(id)).ready);
```

With the original record unchanged by other writers, this prints `Inside false` and `Outside true`. Both `commit()` and `cancel()` resolve to the original session. A finished transaction rejects further operations. Spore releases open transactions when the instance exits.

- `await db.queryStream(sql, params?)` gives an async iterator. Rows carry `type: "row"`, `statement` and `value`. End events carry `type: "end"`, `statement`, `executionTimeMs` and `error`.
- `await db.live(target)` and `await db.liveQuery(sql, params?, statementIndex?)` yield notifications with `queryId`, `action` and `data`. Omit the index to subscribe to all live statements. Iterate with `for await` or `next()`. End a subscription with `return()`, `close()` or `kill()`. Reopen after connection loss.

### API routes and dumps

`db.api(prefix?, defaultHeaders?)` builds a client for routes defined with `DEFINE API`. Await `invoke(method, path, options?)` or a shortcut such as `get`, `post`, `put`, `patch`, `delete` or `trace`. Supply string-valued `query` and `headers` and an optional database `body`. The result contains `status`, `headers` and `body`. With `valueOnly: true`, success returns the body and other statuses reject.

Use `await db.export(file, options?)` to publish a completed dump atomically, `await db.exportStream(options?)` for a cursor of [Bytes](../data/bytes.md), or `await db.import(file)` to restore a dump. Obtain the [file](file.md) from a volume with the corresponding write or read grant.

Set `tables` to a boolean or array of names. Boolean switches include `databaseDefinition`, `users`, `accesses`, `params`, `functions`, `analyzers`, `records`, `apis`, `buckets`, `modules`, `configs` and `sequences`. This build exports current records and rejects `versions: true`.

## Errors

| Exception | Recovery |
|---|---|
| `ReferenceError` | Check the named connection and its visibility. |
| `AccessDeniedError` (`ACCESS_DENIED`) | Verify the action and use a named connection in strict mode. |
| `TypeError` or `RangeError` | Check [value conversion](database-value.md#errors), options, the write modifier and the handle's lifetime. |
| `Error` from a request | Inspect the failing statement or connection. A write may have succeeded before a timeout or transport failure. Check the record before retrying. |

## See also

[Storage](index.md) · [DatabaseValue](database-value.md) · [Access](../runtime/access.md) · [Client contract examples](../../../crates/spore/tests/fixtures/database/client.js)
