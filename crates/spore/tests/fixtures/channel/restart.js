const started = Channel.get("started");
const reader = Channel.get("reader");
const writer = Channel.get("writer");
const marker = Message.builder().build();
if (started.tryRecv() === undefined) {
    started.send(marker);
    reader.recv();
    writer.send(marker);
    throw Error("restart with pending operations");
}
if (writer.tryRecv() !== undefined) throw Error("stopped writer delivered");
const waiting = reader.send(marker);
if (reader.tryRecv() === undefined) throw Error("stopped reader consumed message");
await waiting;
