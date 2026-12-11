const direct = Channel.get("direct");
const control = Channel.get("control");
const buffer = Channel.get("buffer");
const latest = Channel.get("latest");
const message = value => Message.builder().setData(value).build();

if ((await control.recv()).getData() !== "ready") throw Error("reader handshake");
if (await direct.send(message("value\uD800")) !== undefined) throw Error("send result");

const builder = Message.builder();
await buffer.send(builder.setData(1).build());
const second = buffer.send(builder.setData(2).build());
const third = buffer.send(builder.setData(3).build());
let accepted = false;
second.then(() => { accepted = true; });
await Promise.resolve();
if (accepted) throw Error("full buffer accepted a write early");
await control.send(message(null));
await second;
await control.send(message("second accepted"));
await third;

const saved = message(false);
latest.send(saved);
const invalid = latest.send(message(() => {}));
if (!(invalid instanceof Promise)) throw Error("send must return a Promise");
await invalid.then(() => { throw Error("unsupported data accepted"); }, () => {});
if (latest.tryRecv()?.getData() !== false) throw Error("failed send changed buffer");
latest.send(saved);
latest.send(message(null));
if (latest.tryRecv()?.getData() !== null) throw Error("drop did not replace oldest");
if (latest.tryRecv() !== undefined) throw Error("duplicate delivery after drop");
for (const value of [undefined, -0, NaN, Infinity]) {
    latest.send(message(value));
    if (!Object.is(latest.tryRecv().getData(), value)) throw Error("scalar changed");
}
