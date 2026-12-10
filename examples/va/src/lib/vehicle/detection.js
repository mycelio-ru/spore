import {Detection} from "../detection";

export class VehicleDetection extends Detection {
    getLabel() {
        return `hello`
    }
}

export class LegalPlateDetection extends Detection {
    getLabel() {
        return this.getField("text")
    }
}