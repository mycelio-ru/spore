const direct = Channel.get("direct");
const control = Channel.get("control");
const buffer = Channel.get("buffer");

const waiting = direct.recv();
await control.send(Message.builder().setData("ready").build());
const msg = await waiting;
if (msg.getData() !== "value\uD800") {
    throw Error("wrong rendezvous payload");
}

await control.recv();
if (buffer.tryRecv()?.getData() !== 1) throw Error("first buffered message");
await control.recv(); // The second write must resolve while its message is still buffered.
if ((await buffer.recv()).getData() !== 2) throw Error("first blocked writer");
if ((await buffer.recv()).getData() !== 3) throw Error("second blocked writer");
if (buffer.tryRecv() !== undefined) throw Error("duplicate delivery");
