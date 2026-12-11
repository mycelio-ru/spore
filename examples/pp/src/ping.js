const requests = Channel.get("requests");
const replies = Channel.get("replies");
const ping = Message.builder().setData("ping").build();

while (Instance.isRunning()) {
    await requests.send(ping);
    const reply = (await replies.recv()).getData();
    if (reply !== "pong") throw new Error(`Expected pong, received ${reply}`);
    console.log(reply);
}
