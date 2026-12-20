const src = Channel.get("foo");
const latest = Channel.get("bar");
const buffered = Channel.get("baz");
for (const read of ["recv", "tryRecv"]) {
    try { await src[read](); }
    catch (e) { if (String(e).includes("foo")) continue; throw e; }
    throw Error("pipe source allowed " + read);
}

const send = n => src.send(Message.builder().setField("n", Codec.marshal(n)).build());
function expect(channel, n) {
    const message = channel.tryRecv();
    if (!message || Codec.unmarshal(message.getField("n")) !== n) throw Error("expected " + n);
}

await send(1);
await send(2); // The route has taken 2. The full baz queue still holds 1.
expect(latest, 1);
expect(buffered, 1);
await send(3);
expect(buffered, 2);
await send(4); // bar has evicted 2, baz holds 3 and the route is waiting with 4.
expect(latest, 3);
if (latest.tryRecv() !== undefined) throw Error("duplicate delivery");
console.log("pipe waiting on full baz");
