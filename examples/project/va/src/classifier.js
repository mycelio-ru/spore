import {encodeDetection} from "./lib/vehicle/message"
import {Yolo, Class} from './lib/ai/yolo'
import {BoundingBox} from "./lib/detection";
import {VehicleDetection} from "./lib/vehicle/detection";

let classifierChannel = Channel.get("classifier")
let vehicleChannel = Channel.get("vehicle")

let yolo = new Yolo()

let minConfidence = Instance.getVar("min_confidence")

while (Instance.isRunning()) {
    let inputImage = (await classifierChannel.recv()).getField("frame")

    if (inputImage === undefined) {
        await vehicleChannel.send(Message.builder().build())
        break
    }

    const detections = await yolo.detect(inputImage, minConfidence)
    for (let detection of detections.filter(d => [Class.Car, Class.Truck].includes(d.getClass()))) {
        let detectionImage = Canvas
            .builder()
            .setImage(inputImage)
            .build()
            .addModifier(
                new Canvas.CropModifier(
                    detection.getX(),
                    detection.getY(),
                    detection.getWidth(),
                    detection.getHeight(),
                )
            )
            .commit()

        switch (detection.getClass()) {
            case Class.Car:
                await vehicleChannel.send(
                    encodeDetection(
                        new VehicleDetection()
                            .setImage(detectionImage)
                            .setConfidence(detection.getConfidence())
                            .setBoundingBox(
                                new BoundingBox(
                                    detection.getX() / inputImage.width,
                                    detection.getY() / inputImage.height,
                                    detection.getWidth() / inputImage.width,
                                    detection.getHeight() / inputImage.height
                                )
                            )
                    )
                )
                break
        }
    }
}
