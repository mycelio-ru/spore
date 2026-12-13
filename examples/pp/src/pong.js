const requests = Channel.get("requests");
const replies = Channel.get("replies");
const pong = Message.builder().setField("value", Codec.marshal("pong")).build();

while (Instance.isRunning()) {
    const request = Codec.unmarshal((await requests.recv()).getField("value"));
    if (request !== "ping") throw new Error(`Expected ping, received ${request}`);
    console.log(request);
    await replies.send(pong);
}
