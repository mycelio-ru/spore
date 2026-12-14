import {decodeDetection} from "examples/project/va/src/lib/vehicle/message";
import { VehicleDetection as Car } from "examples/project/va/src/lib/vehicle/detection.js";
import { BoundingBox as Box } from "examples/project/va/src/lib/detection.js";
const classChannel = Channel.get("classes");

const first = await classChannel.recv();
const car = decodeDetection(first);
if (!(car instanceof Car) || car.getLabel() !== "hello") throw Error("local class or cache");
if (car.getConfidence() !== 0.25) throw Error("first send lost its snapshot");
const [child, again] = car.getChildren();
if (child !== again || child.getChildren()[0] !== car) throw Error("lost shared or cyclic reference");
const box = car.getBoundingBox();
if (!(box instanceof Box) || box !== child.getBoundingBox() || box.getWidth() !== 30) throw Error("nested box");
const frame = car.getImage();
if (frame !== child.getImage() || frame.width !== 2 || frame.senderOnly !== undefined) throw Error("nested frame");

const second = decodeDetection(await classChannel.recv());
if (second === car || second.getImage() === frame || second.getConfidence() !== 0.75) throw Error("second snapshot");
car.setConfidence(1);
child.setConfidence(0.9);
if (second.getConfidence() !== 0.75 || second.getChildren()[0].getConfidence() !== 0) {
    throw Error("copies share mutable state");
}
await Channel.get("output").send(Message.builder().setField("frame", frame).build());
