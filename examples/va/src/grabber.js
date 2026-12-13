let recorderChannel = Channel.get("recorder")
let classifierChannel = Channel.get("classifier")

let grabber = Grabber
    .builder()
    .setUrl(Instance.getVar("camera_uri"))
    .setUsername(Instance.getVar("camera_username"))
    .setPassword(Instance.getVar("camera_password"))
    .build()

while (Instance.isRunning()) {
    let message = Message
        .builder()
        .setField("frame", await grabber.grab())
        .build()

    await recorderChannel.send(message)
    await classifierChannel.send(message)
}