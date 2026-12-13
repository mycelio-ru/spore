const direct = Channel.get("direct");
const control = Channel.get("control");
const buffer = Channel.get("buffer");

const waiting = direct.recv();
await control.send(Message.builder().setField("value", Codec.marshal("ready")).build());
const msg = await waiting;
if (Codec.unmarshal(msg.getField("value")) !== "value🚀") {
    throw Error("wrong rendezvous payload");
}

await control.recv();
if (Codec.unmarshal(buffer.tryRecv().getField("value")) !== 1) throw Error("first buffered message");
await control.recv(); // The second write must resolve while its message is still buffered.
const first = await buffer.recv();
const data = Codec.unmarshal(first.getField("value"));
if (data.selected.id !== 2) throw Error("invalid first snapshot");
data.selected.id = 42;
const next = Codec.unmarshal(buffer.tryRecv().getField("value"));
if (next?.selected.id !== 3 || next.selected === data.selected) {
    throw Error("invalid second snapshot");
}
if (buffer.tryRecv() !== undefined) throw Error("duplicate delivery");

for (let i = 0; i < 2; i++) {
    const bytes = (await direct.recv()).getField("binary").toUint8Array();
    if (bytes.join() !== "0,17,255") throw Error("invalid binary field");
    bytes.fill(0);
}
