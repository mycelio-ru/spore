export const Class = Object.freeze({
    Unknown: "unknown",
    Person: "person",
    Car: "car",
    Truck: "truck",
    LicensePlate: "license_plate",
})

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
     * @returns {Detection[]}
     */
    detect(image) {
        this.#model.run(Tensor.fromShape([1, 3, 640, 640]))
        return []
    }
}