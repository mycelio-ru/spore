export class Detection {
    /**
     *
     * @type {Image}
     */
    #image = null
    /**
     *
     * @type {BoundingBox}
     */
    #boundingBox = null
    /**
     *
     * @type {number}
     */
    #confidence = 0.0
    /**
     *
     * @type {Detection[]}
     */
    #children = []

    /**
     *
     * @returns {Image}
     */
    getImage() {
        return this.#image
    }

    /**
     *
     * @param {Image} image
     * @returns {this}
     */
    setImage(image) {
        this.#image = image
        return this
    }

    /**
     *
     * @returns {BoundingBox}
     */
    getBoundingBox() {
        return this.#boundingBox
    }

    /**
     *
     * @param {BoundingBox} value
     * @returns {this}
     */
    setBoundingBox(value) {
        this.#boundingBox = value
        return this
    }

    /**
     *
     * @returns {number}
     */
    getConfidence() {
        return this.#confidence
    }

    /**
     *
     * @param {number} value
     * @returns {this}
     */
    setConfidence(value) {
        this.#confidence = value
        return this
    }

    /**
     *
     * @returns {string}
     */
    getLabel() {
        throw new Error("not implemented")
    }

    /**
     *
     * @param {Detection} child
     * @returns {this}
     */
    addChild(child) {
        this.#children.push(child)
        return this
    }

    /**
     *
     * @returns {Detection[]}
     */
    getChildren() {
        return this.#children
    }

    /**
     *
     * @param {Detection[]} children
     */
    addChildren(children) {
        children.forEach((child) => this.addChild(child))
    }
}

export class BoundingBox {
    #x = 0
    #y = 0
    #width = 0
    #height = 0

    /**
     *
     * @param {number} x
     * @param {number} y
     * @param {number} width
     * @param {number} height
     */
    constructor(x, y, width, height) {
        this.#x = x
        this.#y = y
        this.#width = width
        this.#height = height
    }

    getX() {
        return this.#x
    }

    getY() {
        return this.#y
    }

    getWidth() {
        return this.#width
    }

    getHeight() {
        return this.#height
    }
}