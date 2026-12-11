const frame = (await Channel.get("input").recv()).getData();
frame.owner = "source";
const message = Message.builder().setData(frame).build();
await Channel.get("early").send(message);
await Channel.get("late").send(message);
if (frame.owner !== "source") throw Error("source wrapper was shared");
