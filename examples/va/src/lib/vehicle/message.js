import {BoundingBox} from "../detection"
import {VehicleDetection, LegalPlateDetection} from "./detection"

const types = [VehicleDetection, LegalPlateDetection]

export function encodeDetection(root) {
    const builder = Message.builder()
    const ids = new Map()
    const detections = []
    const frames = new Map()
    const boxes = new Map()
    const bounds = []

    function id(detection) {
        if (!ids.has(detection)) {
            ids.set(detection, detections.length)
            detections.push(detection)
        }
        return ids.get(detection)
    }

    id(root)
    const nodes = []
    for (const detection of detections) {
        const type = types.indexOf(detection.constructor)
        if (type < 0) throw new TypeError("Unknown detection type")
        const box = detection.getBoundingBox()
        if (box && !boxes.has(box)) {
            boxes.set(box, bounds.length)
            bounds.push([box.getX(), box.getY(), box.getWidth(), box.getHeight()])
        }
        const image = detection.getImage()
        if (image && !frames.has(image)) {
            const field = "frame" + frames.size
            builder.setField(field, image)
            frames.set(image, field)
        }
        nodes.push({type, box: boxes.get(box) ?? null, frame: frames.get(image) ?? null,
            confidence: detection.getConfidence(), children: detection.getChildren().map(id)})
    }
    return builder.setField("metadata", Codec.marshal({nodes, bounds})).build()
}

export function decodeDetection(message) {
    const {nodes, bounds} = Codec.unmarshal(message.getField("metadata"))
    const boxes = bounds.map(coords => new BoundingBox(...coords))
    const detections = nodes.map(node => new types[node.type]())
    const frames = new Map()
    nodes.forEach((node, i) => {
        if (node.frame !== null && !frames.has(node.frame)) {
            const frame = message.getField(node.frame)
            if (!frame) throw new TypeError("Missing detection frame")
            frames.set(node.frame, frame)
        }
        detections[i].setImage(frames.get(node.frame) ?? null)
            .setConfidence(node.confidence).setBoundingBox(boxes[node.box] ?? null)
            .addChildren(node.children.map(index => detections[index]))
    })
    return detections[0]
}
