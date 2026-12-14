export class Entity {
    /**
     *
     * @type {string}
     */
    #id
    /**
     * @type {DateTime}
     */
    #createdAt
    /**
     * @type {DateTime}
     */
    #updatedAt

    /**
     *
     * @param {string} id
     * @param {DateTime} createdAt
     * @param {DateTime} updatedAt
     */
    constructor(id, createdAt, updatedAt) {
        this.#id = id
        this.#createdAt = createdAt
        this.#updatedAt = updatedAt
    }
    getId() {
        return this.#id
    }
}