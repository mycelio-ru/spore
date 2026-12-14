import {Registry} from "./lib/vehicle/registry";
import {Drawer} from "./lib/drawing";

let recorderChannel = Channel.get("recorder")

let recorder = Recorder
    .builder()
    .setUrl(Instance.getVar("media_server_uri"))
    .setUsername(Instance.getVar("media_server_username"))
    .setPassword(Instance.getVar("media_server_password"))
    .build()

let drawer = new Drawer()
let vehicleRegistry = new Registry(Database.get("vehicles"))
let prevTime

try {
    while (Instance.isRunning()) {
        prevTime = Time.now()

        let image = (await recorderChannel.recv()).getField("frame")

        if (image === undefined) break

        let canvas = Canvas
            .builder()
            .setImage(image)
            .build()

        drawer.addDrawables(
            vehicleRegistry
                .getVehiclesDetectedSince(prevTime)
                .map((vehicle) => vehicle.toDrawable(vehicleRegistry.getLastDetection(vehicle.getId())))
        )

        await recorder.record(drawer.draw(canvas).commit())
    }
} finally {
    await recorder.close()
}
