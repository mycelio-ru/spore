const requests = Channel.get("requests");
const replies = Channel.get("replies");
const ping = Message.builder().setField("value", Codec.marshal("ping")).build();

while (Instance.isRunning()) {
    await requests.send(ping);
    const reply = Codec.unmarshal((await replies.recv()).getField("value"));
    if (reply !== "pong") throw new Error(`Expected pong, received ${reply}`);
    console.log(reply);
}
