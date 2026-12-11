import { classChannel } from "./transport.js";
import { Detection as VehicleDetection } from "examples/va/src/lib/detection.js";

for (let i = 0; i < 2; i++) {
    const message = await classChannel.recv();
    try {
        message.getData();
        throw Error("restored a type without its defining module");
    } catch (error) {
        if (!(error instanceof TypeError) ||
            !error.message.includes("examples/va/src/lib/vehicle/detection.js#VehicleDetection")) throw error;
    }
}
