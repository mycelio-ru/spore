export class Prediction {
    #x = 0
    #y = 0
    #width = 0
    #height = 0
    #text = ""
    #confidence = 0.0

    constructor(x, y, width, height, text, confidence) {
        this.#x = x
        this.#y = y
        this.#width = width
        this.#height = height
        this.#text = text
        this.#confidence = confidence
    }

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
     * @returns {string}
     */
    getText() {
        return this.#text
    }


    /**
     *
     * @returns {number}
     */
    getConfidence() {
        return this.#confidence
    }
}

export class PaddleOCR {
    /**
     *
     * @param {Image} image
     * @returns {Prediction[]}
     */
    predict(image) {
        return []
    }
}