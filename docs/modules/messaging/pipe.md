# Pipe

A pipe forwards each item from a source channel to every configured destination. Use separate destination queues when each consumer needs its own copy of the delivery.

## Configuration

Append this example to the [Hello World configuration](../../../examples/projects/hello-world/config.toml). All three channels default to `message`.

```toml
[[channel]]
id = "incoming"
capacity = 1
publish = true

[[channel]]
id = "work"
capacity = 1
publish = true

[[channel]]
id = "audit"
capacity = 1
publish = true

[[pipe]]
src = "incoming"
dst = ["work", "audit"]
```

| Name | Type | Required | Default | Description |
|---|---|---|---|---|
| `src` | string | Yes | — | An existing channel. Each source can have only one pipe. |
| `dst` | string array | Yes | — | One or more distinct destination IDs |

## JS API

A pipe needs no JavaScript object. Use [Channel](channel.md) at the endpoints. Replace `src/main.js` with the following code and run `spore serve`. It prints `work 7` and `audit 7`.

```js
const input = Channel.get("incoming");
await input.send(Message.builder().setField("id", Codec.marshal(7)).build());
input.close();

for (const name of ["work", "audit"]) {
    const job = await Channel.get(name).recv();
    console.log(name, Codec.unmarshal(job.getField("id")));
}
```

## Concurrency and closure

The source owns the input buffer. A successful send confirms acceptance at the source. It does not confirm delivery to the destinations. A full destination with policy `block` can stall forwarding to every branch, including those with policy `drop`.

The pipe owns reads from its source and closure of its destinations. A destination closes after all incoming routes finish delivering. Direct writers to that destination then get `ChannelClosedError` (`CHANNEL_CLOSED`).

## Errors

Configuration loading rejects cycles, missing channels, duplicate destinations, multiple pipes from one source, and incompatible types. Reading a pipe source from JS causes `TypeError`. The error rejects `recv()` and throws synchronously from `tryRecv()`. Read a destination instead.

## See also

[Messaging](index.md) · [Queue capacity](channel.md#configuration) · [Message ownership](message.md#resource-ownership)
