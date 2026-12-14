export const Class = Object.freeze({
    Unknown: "unknown",
    Person: "person",
    Car: "car",
    Truck: "truck",
    LicensePlate: "license_plate",
})

// COCO class IDs in the YOLO26n export used by this example.
const classes = new Map([[0, Class.Person], [2, Class.Car], [7, Class.Truck]])

export class Detection {
    #clazz = Class.Unknown
    #x = 0
    #y = 0
    #width = 0
    #height = 0
    #confidence = 0.0

    /**
     *
     * @param {string} clazz
     * @param {number} x
     * @param {number} y
     * @param {number} width
     * @param {number} height
     * @param {number} confidence
     */
    constructor(clazz, x, y, width, height, confidence) {
        this.#clazz = clazz
        this.#x = x
        this.#y = y
        this.#width = width
        this.#height = height
        this.#confidence = confidence
    }

    /**
     *
     * @returns {string}
     */
    getClass() {
        return this.#clazz
    }

    /**
     *
     * @returns {number}
     */
    getX() {
        return this.#x
    }

    /**
     *
     * @returns {number}
     */
    getY() {
        return this.#y
    }

    /**
     *
     * @returns {number}
     */
    getWidth() {
        return this.#width
    }

    /**
     *
     * @returns {number}
     */
    getHeight() {
        return this.#height
    }

    /**
     *
     * @returns {number}
     */
    getConfidence() {
        return this.#confidence
    }
}

export class Yolo {
    /**
     *
     * @type {Model}
      */
    #model = null

    constructor() {
        this.#model = Model.get("yolo")
    }
    /**
     *
     * @param {Image} image
     * @param {number} minConfidence
     * @returns {Promise<Detection[]>}
     */
    async detect(image, minConfidence = 0.25) {
        const {tensor, scale, left, top} = image.toLetterboxTensor(640, 640)
        const {output0} = await this.#model.run(tensor)
        const shape = output0?.shape
        if (!(output0 instanceof Tensor) || output0.dtype !== "float32" ||
            shape.length !== 3 || shape[0] !== 1 || shape[2] !== 6) {
            throw new Error("yolo: expected end-to-end output0 float32[1,N,6]")
        }

        const rows = output0.toTypedArray()
        const detections = []
        for (let i = 0; i < rows.length; i += 6) {
            const score = rows[i + 4]
            if (score <= 0 || score < minConfidence) continue
            // Enclose the box in integer source pixels for Canvas.CropModifier.
            const x = Math.max(0, Math.floor((rows[i] - left) / scale))
            const y = Math.max(0, Math.floor((rows[i + 1] - top) / scale))
            const right = Math.min(image.width, Math.ceil((rows[i + 2] - left) / scale))
            const bottom = Math.min(image.height, Math.ceil((rows[i + 3] - top) / scale))
            if (right > x && bottom > y) {
                const clazz = classes.get(rows[i + 5]) ?? Class.Unknown
                detections.push(new Detection(clazz, x, y, right - x, bottom - y, score))
            }
        }
        return detections
    }
}
