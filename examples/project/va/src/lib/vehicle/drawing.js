import {Drawable} from "../view";
import {VehicleDetection} from "./detection";

export class VehicleDrawable extends Drawable {
    /**
     *
     * @type {VehicleEntity}
     */
    #car = null
    /**
     *
     * @type {VehicleDetection}
     */
    #detection = null

    /**
     *
     * @param {VehicleEntity} entity
     * @param {VehicleDetection} detection
     */
    constructor(entity, detection) {
        super()

        this.#car = entity
        this.#detection = detection
    }


    draw(canvas) {
        canvas.addRectangle(
            this.#detection.getBoundingBox().getX() * canvas.getWidth(),
            this.#detection.getBoundingBox().getY() * canvas.getHeight(),
            this.#detection.getBoundingBox().getWidth() * canvas.getWidth(),
            this.#detection.getBoundingBox().getHeight() * canvas.getHeight(),
        )

        canvas.addText(
            this.#detection.getBoundingBox().getX() * canvas.getWidth(),
            this.#detection.getBoundingBox().getY() * canvas.getHeight(),
            this.#car.getId()
        )

        // TODO draw plate
        // this.#appearance.getChildren().filter((child) => (typeof child) === LegalPlateAppearance )
    }
}