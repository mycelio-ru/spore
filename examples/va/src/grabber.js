let recorderChannel = Channel.get("recorder")
let classifierChannel = Channel.get("classifier")

let grabber = Grabber
    .builder()
    .setUrl(Instance.getVar("camera_uri"))
    .setUsername(Instance.getVar("camera_username"))
    .setPassword(Instance.getVar("camera_password"))
    .build()

try {
    while (Instance.isRunning()) {
        const image = await grabber.grab()
        if (image === undefined) {
            const end = Message.builder().build()
            await recorderChannel.send(end)
            await classifierChannel.send(end)
            break
        }
        const message = Message.builder().setField("frame", image).build()
        await recorderChannel.send(message)
        await classifierChannel.send(message)
    }
} finally {
    await grabber.close()
}
