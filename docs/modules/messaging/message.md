# Message

Use a message to carry several resources as one queue item. For example, put a frame in one field and encoded metadata in another. An empty message can serve as a notification.

## Configuration

Messages need no separate TOML declaration. Use a [message channel](channel.md#configuration) to send one. If you limit the available APIs, enable `message` or `channel`. Include `codec` for the example below.

## JS API

Try this in the [Hello World entry file](../../../examples/projects/hello-world/src/main.js). It prints `Job 7`.

```js
const builder = Message.builder();
builder.setField("id", Codec.marshal(7));
const job = builder.build();
builder.setField("id", Codec.marshal(8));
console.log("Job", Codec.unmarshal(job.getField("id")));
```

| Signature | Returns |
|---|---|
| `Message.builder()` | An empty builder |
| `builder.setField(name, value)` | The same builder, with the named field added or replaced |
| `builder.build()` | A message with a snapshot of the builder's fields |
| `message.getField(name)` | A wrapper over the stored resource or `undefined` if the field is absent |

| Name | Type | Required | Default | Description |
|---|---|---|---|---|
| `name` | string | Yes | — | Field key for reading or writing |
| `value` | `Bytes`, `Image`, or a stream block | For writes | — | Resource to store |

### Resource ownership

Changing the builder leaves previously built messages intact. Delivering or forwarding a message shares the underlying bytes, pixels, or samples. The queue counts the message as one item regardless of field count. Holding a stream block retains its pool buffer.

Use [`Codec.marshal(value)`](../data/codec.md) for JSON-compatible metadata. Pass the resulting bytes to `Codec.unmarshal` at the receiver. A class instance needs an explicit representation if you want to rebuild it in another context.

## Errors

A non-string field name or unsupported resource causes a synchronous `TypeError`. Check for `undefined` before decoding an optional field. A channel carrying raw bytes or images rejects a message even when the message contains just one field.

## See also

[Messaging](index.md) · [Producer and consumer](../../guides/producer-consumer.md)
