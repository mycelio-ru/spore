# DatabaseValue

Use `DatabaseValue` to keep a record's table and key type together. A string argument to `db.select` names a table. A record ID selects one record.

## JS API

The `database` capability exposes the factories even without an open session. This example runs in [Hello World](../../getting-started.md) and prints `job:demo`.

```js
const id = DatabaseValue.recordId("job", "demo");
console.log(id.toString());
```

| Signature | Result |
|---|---|
| `DatabaseValue.recordId(table, key)` | A typed record ID using the supplied table name and key, including a compound key. |
| `DatabaseValue.recordRange(table, start, end, options?)` | A range of keys within a table. Pass `undefined` for either open end. |
| `value.toString()` | The SurrealQL spelling of a native value. Keep the native value for binding it to a query. |

The default range includes `start` and excludes `end`. Set `startInclusive` or `endInclusive` to a boolean to change either boundary. For example, `DatabaseValue.recordRange("job", 1, 4)` covers integer keys 1, 2 and 3.

### Result types

With the [catalog session](database.md#js-api), use `db.queryTyped(sql, params?)` for one query or `db.typed()` for a synchronous view of the same session with typed results across queries, record operations and functions.

| Database value | Ordinary result | Typed result |
|---|---|---|
| `NONE` and `NULL` | `undefined` and `null` | Same |
| Record ID or datetime | String | Native value that can be bound again |
| Signed integer outside the JS safe range | `RangeError` | `BigInt` |
| Bytes | Immutable [Bytes](../data/bytes.md) | Same |

Typed mode also preserves special values such as UUIDs, decimals and durations. Plain input objects, arrays, variables and function arguments use the same conversion rules. Spore snapshots a mutable `Uint8Array` at the call, respecting its offset. Immutable `Bytes` keep their original buffer until serialization.

### Vectors

Pass a `Float32Array`, `Float64Array` or a float32 [tensor](../data/tensor.md) of shape `[D]` or `[1, D]` as a vector. To interpret packed binary data, specify little-endian float32 explicitly. Run this after getting `db` in the catalog example with `manage` permission. It prints `1,2`.

```js
const bytes = Bytes.copyFrom(new Uint8Array([0, 0, 128, 63, 0, 0, 0, 64]));
const v = db.vector(bytes, { dtype: "float32", byteOrder: "little" });
const [values] = await db.query("RETURN $v", { v });
console.log(values.join(","));
```

## Errors

`TypeError` indicates an invalid key, non-boolean range flag, unsupported parameter or vector format. A packed float32 buffer whose length is not divisible by four causes `RangeError`. For conversion errors on special result values, use typed mode before reading them.

## See also

[Storage](index.md) · [Database operations](database.md#records-and-queries) · [Bytes](../data/bytes.md)
