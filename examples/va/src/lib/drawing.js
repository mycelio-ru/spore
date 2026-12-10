export class Drawable {
    /**
     *
     * @param {Canvas} canvas
     */
    draw(canvas) {
        throw new Error("not implemented")
    }
}

export class Drawer {
    /**
     *
     * @type {Drawable[]}
     */
    #items = []

    /**
     *
     * @param {Canvas} canvas
     * @returns {Canvas}
     */
    draw(canvas) {
        for (let item of this.#items) {
            item.draw(canvas)
        }

        return canvas
    }

    /**
     *
     * @param {Drawable} item
     * @returns {this}
     */
    addDrawable(item) {
        this.#items.push(item)
        return this
    }

    /**
     *
     * @param {Drawable[]} items
     * @returns {this}
     */
    addDrawables(items) {
        this.#items.push(...items)
        return this
    }
}