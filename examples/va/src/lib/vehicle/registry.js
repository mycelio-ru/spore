import {Entity} from "../entity";
import {VehicleDrawable} from "./drawing";
import {VehicleDetection} from "./detection";
import {VehicleReID} from "../ai/vehiclereid";


export class VehicleEntity extends Entity {
    /**
     * @type {string}
     */
    #kind
    /**
     * @type {string}
     */
    #brand
    /**
     * @type {string}
     */
    #color

    /**
     *
     * @param {string} id
     * @param {DateTime} createdAt
     * @param {DateTime} updatedAt
     * @param {string} kind
     * @param {string} brand
     * @param {string} color
     */
    constructor(id, createdAt, updatedAt, kind, brand, color) {
        super(id, createdAt, updatedAt);

        this.#kind = kind
        this.#brand = brand
        this.#color = color
    }

    /**
     *
     * @param {VehicleDetection} detection
     * @returns VehicleDrawable
     */
    toDrawable(detection) {
        return new VehicleDrawable(this, detection)
    }
}

export class Registry {
    #db = null
    /**
     *
     * @type {VehicleReID}
     */
    #vehicleReId = null

    /**
     *
     * @param {Connection} db
     */
    constructor(db) {
        this.#db = db
        this.#vehicleReId = new VehicleReID()
    }

    async #init() {
        const migrations = await Volume.get("migrations").list({ filter: file => file.path.endsWith(".sql") });
        for (const migration of migrations.toSorted((a, b) => a.path.localeCompare(b.path))) {
            await this.#db.query(await migration.readText())
        }
    }

    /**
     *
     * @param {VehicleDetection} detection
     * @returns {Suggestion[]}
     */
    suggest(detection) {
        this.#db.query(
            ```
            SELECT
                id,
                kind,
                brand,
                color,
                vector::distance::knn() AS distance
            FROM vehicle
            WHERE
                embedding <|$\{limit\}, 100|> $embedding
            ORDER BY
                distance ASC
            ```,
            {
                limit: 5,
                embedding: this.#vehicleReId.embedding(detection.getImage())
            }
        )

        return []
    }

    /**
     *
     * @param {VehicleDetection} detection
     * @returns {Suggestion | null}
     */
    getBestSuggestion(detection) {
        let suggestions = this.suggest(detection)

        if (suggestions.length < 1) {
            return null
        }

        return suggestions[0]
    }

    /**
     *
     * @param {string} id
     * @param {VehicleDetection} detection
     */
    registerDetection(id, detection) {
        this.#db.create("detection").content(
            {
                vehicle: `vehicle:${id}`,
                embedding: this.#vehicleReId.embedding(detection.getImage()),
            }
        )
    }

    /**
     *
     * @param {Datetime} since
     * @returns {VehicleEntity[]}
     */
    getVehiclesDetectedSince(since) {
        return db.query(
            ```
                SELECT
                    *,
                    vehicle.* AS v
                FROM detection
                WHERE created_at >= $since
                ORDER BY created_at DESC
            ```,
            {
                since: since
            }
        ).map(
            (record) => new VehicleEntity(
                record["v"]["id"],
                record["v"]["created_at"],
                record["v"]["updated_at"],
                record["v"]["kind"],
                record["v"]["brand"],
                record["v"]["color"],
            )
        )
    }

    /**
     *
     * @param {string} id
     * @returns {VehicleDetection}
     */
    getLastDetection(id) {

    }
}

export class Suggestion {
    /**
     *
     * @type {VehicleEntity}
     */
    #entity = null
    /**
     *
     * @type {number}
     */
    #confidence = 0.0

    /**
     *
     * @param {VehicleEntity} entity
     */
    constructor(entity) {
        this.#entity = entity
    }

    /**
     *
     * @returns {VehicleEntity}
     */
    getEntity() {
        return this.#entity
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
}