# Codec

Encode metadata as UTF-8 JSON to pass between JavaScript contexts. The `codec` [capability](../index.md#capabilities) also enables [Bytes](bytes.md).

## JS API

Try this in [Hello World](../../getting-started.md). It prints `queued` because the second decode creates a fresh object.

```js
const payload = Codec.marshal({ id: 7, state: "queued" });
const first = Codec.unmarshal(payload);
first.state = "done";
console.log(Codec.unmarshal(payload).state);
```

| Signature | Required input | Result |
|---|---|---|
| `Codec.marshal(value)` | A JSON-compatible tree | Immutable `Bytes` with UTF-8 JSON |
| `Codec.unmarshal(bytes)` | A `Bytes` buffer | A new JavaScript value. Decoded objects have the standard object prototype. |

### Accepted values

- Use `null`, booleans, Unicode strings and finite numbers. The sign of `-0` survives encoding.
- Use dense arrays with the standard array prototype. Every index needs a value. Extra properties are rejected.
- Use plain objects with the standard or null prototype. Keys must be strings and each own property must be an enumerable data property.
- Nest up to 127 containers. Each object or array may appear only once, including across sibling branches.

Store an image in a separate [message field](../messaging/message.md) and encode its label or coordinates with `Codec`. This keeps the pixels out of the JSON.

## Errors

| Exception | Cause and recovery |
|---|---|
| `TypeError` on encode | A cycle, shared object, unsupported resource, accessor, symbol, invalid Unicode surrogate or other unsupported value. Build a plain tree and copy repeated subobjects. |
| `TypeError` on decode | The argument is not `Bytes`. For a `Uint8Array`, call `Bytes.copyFrom(view)` first. |
| `SyntaxError` on decode | The bytes contain malformed UTF-8 or JSON. Keep the original buffer for inspection or reject the input. |

## See also

[Data representations](index.md) · [Producer and consumer](../../guides/producer-consumer.md) · [File processing](../../guides/file-processing.md)
