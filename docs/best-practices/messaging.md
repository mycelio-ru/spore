# Choose channel capacity and overflow behavior

## Problem

A producer outpaces its consumer. A larger buffer can hide the delay for a short test while retaining more data in memory.

## Recommendation

Decide which items you can afford to lose. Use `block` and await each send for work that must reach a reader. Use `drop` only when a newer item can replace an older queued one, such as a live preview.

## Rationale

[Capacity](../modules/messaging/channel.md#configuration) counts items. A zero-capacity blocking channel waits for a reader. A full blocking queue delays the next sender. A full dropping queue discards the oldest buffered item. A successful send confirms acceptance. Processing may still fail later.

## Example

Start with [producer and consumer](../guides/producer-consumer.md). Compare capacities 1 and 0 with `block`. Both runs should process IDs 1, 2 and 3. To test replacement deterministically, use this channel in [Hello World](../getting-started.md) and replace the entire entry point.

```toml
[[channel]]
id = "preview"
capacity = 1
publish = true
policy = "drop"
```

```js
const preview = Channel.get("preview");
for (const id of [1, 2]) {
    await preview.send(Message.builder().setField("id", Codec.marshal(id)).build());
}
preview.close();
console.log("Latest", Codec.unmarshal((await preview.recv()).getField("id")));
```

Run `spore serve`. Only `Latest 2` should appear from the application. This single-instance test would stall on the second send with `block` because it has no concurrent reader.

## Trade-offs

A larger buffer absorbs short bursts with additional memory and queue latency. Blocking exposes sustained overload to senders. Dropping bounds queued items but requires a loss-tolerant consumer. Neither policy provides durable delivery across process failure. Assign one owner to [close the channel](../modules/messaging/channel.md#lifecycle) after all producers finish.
