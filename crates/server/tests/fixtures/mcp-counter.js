let n = 0;
export function next() { return ++n; }
await Channel.get("ready").send(Message.builder().build());
await Channel.get("done").recv();
