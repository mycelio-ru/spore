const frame = (await Channel.get("input").recv()).getField("frame");
frame.owner = "source";
const message = Message.builder().setField("frame", frame).build();
await Channel.get("early").send(message);
await Channel.get("late").send(message);
if (frame.owner !== "source") throw Error("source wrapper was shared");
