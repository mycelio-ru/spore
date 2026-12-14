import {decodeDetection} from "./lib/vehicle/message"
import {PaddleOCR} from "./lib/ai/paddleocr"
import {Yolo, Class} from "./lib/ai/yolo"
import {BoundingBox} from "./lib/detection"
import {Registry} from "./lib/vehicle/registry";
import {LegalPlateDetection, VehicleDetection} from "./lib/vehicle/detection";

let vehicleChannel = Channel.get("vehicle")

let yolo = new Yolo()
let paddleOCR = new PaddleOCR()

let vehicleRegistry = new Registry(Database.get("vehicles"))

let licensePlateMinConfidence = Instance.getVar("license_plate_min_confidence")
let licensePlateTextMinConfidence = Instance.getVar("license_plate_text_min_confidence")

/**
 *
 * @param {Image} image
 * @returns {Promise<LegalPlateDetection[]>}
 */
async function resolvePlateDetections(image) {
    const plates = []
    const detections = await yolo.detect(image, licensePlateMinConfidence)
    for (let detection of detections.filter(d => d.getClass() === Class.LicensePlate)) {
        let plateImage = Canvas
            .builder()
            .setImage(image)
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

        for (let prediction of paddleOCR.predict(plateImage).filter((p) => p.getConfidence() >= licensePlateTextMinConfidence)) {
            plates.push(new LegalPlateDetection()
                .setBoundingBox(
                    new BoundingBox(
                        prediction.getX(),
                        prediction.getY(),
                        prediction.getWidth(),
                        prediction.getHeight()
                    )
                )
                .setConfidence(prediction.getConfidence())
                .setImage(plateImage))
        }
    }
    return plates
}

while (Instance.isRunning()) {
    const message = await vehicleChannel.recv()
    if (message.getField("metadata") === undefined) break

    /**
     *
     * @type {VehicleDetection}
     */
    let detection = decodeDetection(message)

    detection.addChildren(await resolvePlateDetections(detection.getImage()))

    let suggestion = vehicleRegistry.getBestSuggestion(detection)

    if (!!suggestion) {
        vehicleRegistry.registerDetection(suggestion.getEntity().getId(), detection)

        const path = `${suggestion.getEntity().getId()}/${UUID.generate()}.jpg`
        await Volume.get("vehicle").get(path).write(detection.getImage().encode("jpeg"))
    }
}
