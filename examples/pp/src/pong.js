const requests = Channel.get("requests");
const replies = Channel.get("replies");
const pong = Message.builder().setData("pong").build();

while (Instance.isRunning()) {
    const request = (await requests.recv()).getData();
    if (request !== "ping") throw new Error(`Expected ping, received ${request}`);
    console.log(request);
    await replies.send(pong);
}
