# Channel

A channel carries one type of value. Open a published channel by ID in every instance that needs it. Senders and receivers share the queue, including its closed state.

## Configuration

```toml
[[channel]]
id = "jobs"
publish = true
type = "message"
capacity = 1
policy = "block"
```

| Field | Type | Required | Default | Description |
|---|---|---|---|---|
| `id` | string | Yes | — | Unique channel ID |
| `capacity` | integer | Yes | — | Maximum buffered items, zero or greater |
| `publish` | boolean | No | `false` | Make the channel available to `Channel.get` |
| `type` | string | No | Inferred | Value type shared by all connected ports |
| `policy` | string | No | `block` | Behavior when the buffer fills |

With `block`, a full buffer makes the next send wait. A zero-capacity channel requires a direct handoff to a receiver. With `drop`, a full buffer discards the oldest item to accept a new one. This requires positive capacity.

| Type | JavaScript value |
|---|---|
| `message` | A [Message](message.md), possibly empty |
| `bytes` | A `Bytes` buffer, possibly empty |
| `image` | An `Image` |
| `tensor` | A `Tensor`, including a view |
| `signal` | A [stream block](../signal/graph.md#stream-blocks) from a signal graph |

Type constraints propagate through [pipes](pipe.md) in both directions. A signal port implies `signal`. Without a constraint, the type is `message`. Conflicting types and signal channels without a graph port fail during configuration loading.

## JS API

Add the channel declaration above to the [Hello World configuration](../../../examples/projects/hello-world/config.toml). Replace `src/main.js` with this round trip. It needs one buffer slot because the same instance sends before it starts reading.

```js
const jobs = Channel.get("jobs");
await jobs.send(Message.builder().build());
jobs.close();
const job = await jobs.recv();
console.log("Received", jobs.type, job.getField("id") === undefined);
```

Run `spore serve` and look for `Received message true`. The buffered item survives closure.

| Call or property | Result | Behavior |
|---|---|---|
| `Channel.get(id)` | Channel handle | Open a published channel synchronously by its string ID. |
| `channel.type` | string | Resolved item type, read-only. |
| `channel.canClose` | boolean | Whether this caller can close the channel. This is not a test of whether it is open. |
| `channel.send(value)` | `Promise<void>` | Wait until the channel accepts the item. |
| `channel.recv()` | Promise of one item | Wait for an item or the end of the stream. |
| `channel.tryRecv()` | Item or `undefined` | Return immediately. Only an empty, open queue returns `undefined`. |
| `channel.close()` | `undefined` | Close writing for all participants. Repeatable on a channel the caller can close. |

### Lifecycle

Closing rejects pending and future sends. Reads keep returning buffered values until the queue drains. Then `recv()` rejects and `tryRecv()` throws synchronously. Catch the exception around the read alone, as in the [consumer loop](../../guides/producer-consumer.md#srcconsumerjs).

The signal graph owns the lifetime of a signal channel. A handle opened before the first successful start binds to that generation. Reopen it after a graph restart. The previous handle keeps the original generation's result.

### Permissions

The `channel` capability enables `message` and its dependencies. Under [strict access](../runtime/access.md), grant `send` to writers, `recv` to readers, and `manage` to the owner of channel closure. A pipe or graph can reserve an operation even when a caller has the grant.

## Errors

| Error | Cause and response |
|---|---|
| `ReferenceError` | Check the ID, `publish`, visibility and capability list. |
| `TypeError` | Check the ID type, item type, or ownership of reads and closure. A mismatched send rejects before changing the queue. |
| `AccessDeniedError` (`ACCESS_DENIED`) | Check the requested operation against the caller's grants. |
| `ChannelClosedError` (`CHANNEL_CLOSED`) | Stop sending or finish the read loop. Inspect `channelId`, `channelType`, `operation`, and `generation`. The generation is a `bigint` for signals and `undefined` otherwise. |

## See also

[Messaging](index.md) · [Choosing capacity](../../best-practices/messaging.md) · [Message fields](message.md) · [Channel metrics](../runtime/metric.md#resource-metrics)
