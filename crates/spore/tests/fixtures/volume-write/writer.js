const sync = Channel.get("sync");
await sync.recv();
const file = Volume.get("output").get("nested/file");
const bytes = new Uint8Array([5, 0, 255, 7]);
const pending = file.write(bytes.subarray(1, 3));
bytes.fill(42);
if (await pending !== undefined) throw Error("unexpected write result");
await sync.send(Message.builder().setData(true).build());
