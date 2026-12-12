const output = Volume.get("output");
const source = Volume.get("source");
const path = "nested/file";
const options = { filter: file => file.path === path };
const file = output.get(path);
if (output.find(options).length) throw Error("expected an empty volume");

const sync = Channel.get("sync");
await sync.send(Message.builder().setData(true).build());
await sync.recv();
const files = output.find(options);
if (files.length !== 1 || (await file.read()).join() !== "0,255") throw Error("missing writer snapshot");

const tail = await files[0].read({ offset: 1, size: 1 });
if (tail.length !== 1 || tail[0] !== 255) throw Error("wrong range from writer snapshot");

for (const pending of [source.get(path).write(new Uint8Array()), file.write([1])]) {
    if (!(pending instanceof Promise)) throw Error("expected rejected Promise");
    await pending.then(() => { throw Error("invalid write succeeded"); }, () => {});
}
if ((await source.get(path).read()).join() !== "0,255") throw Error("failed write changed bytes");
await files[0].write(new Uint8Array());
if ((await file.read()).length) throw Error("empty replacement failed");
