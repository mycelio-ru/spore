import {Yolo, Class} from './lib/ai/yolo'
import {BoundingBox} from "./lib/detection";
import {VehicleDetection} from "./lib/vehicle/detection";

let classifierChannel = Channel.get("classifier")
let vehicleChannel = Channel.get("vehicle")

let yolo = new Yolo()

let minConfidence = Instance.getVar("min_confidence")

while (Instance.isRunning()) {
    let inputImage = await classifierChannel.recv()

    for (let detection of yolo.detect(inputImage).filter((d) => d.getClass() in [Class.Car, Class.Truck] && d.getConfidence() >= minConfidence)) {
        let detectionImage = Canvas
            .builder()
            .setImage(detectionImage)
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
                    Message
                        .builder()
                        .setData(
                            new VehicleDetection()
                                .setImage(detectionImage)
                                .setConfidence(detection.getConfidence())
                                .setBoundingBox(
                                    new BoundingBox(
                                        detection.getX() / image.getWidth(),
                                        detection.getY() / image.getHeight(),
                                        detection.getWidth() / image.getWidth(),
                                        detection.getHeight() / image.getHeight()
                                    )
                                )
                        )
                        .build()
                )
                break
        }
    }
}