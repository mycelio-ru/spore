const input = Instance.getVar("input");
const message = await Channel.get(input).recv();
const frame = message.getData();
if (frame !== message.getData() || frame.owner !== undefined) throw Error("incorrect wrapper identity");
if (frame.width !== 2 || frame.height !== 1 || frame.format !== "rgb8") throw Error("incorrect metadata");
if (Reflect.set(frame, "width", 99)) throw Error("mutable frame width");
frame.owner = input;

if (input === "late") {
    const release = Channel.get("release");
    await release.send(Message.builder().setData(true).build());
    await release.recv();
}
if (frame.owner !== input) throw Error("consumer wrapper was shared");
await Channel.get("result").send(message);
