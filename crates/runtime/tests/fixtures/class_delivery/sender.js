import {encodeDetection} from "examples/project/va/src/lib/vehicle/message";
import { VehicleDetection } from "examples/project/va/src/lib/vehicle/detection";
import { BoundingBox } from "examples/project/va/src/lib/detection";
const classChannel = Channel.get("classes");

const frame = (await Channel.get("input").recv()).getField("frame");
frame.senderOnly = true;
const box = new BoundingBox(10, 20, 30, 40);
const child = new VehicleDetection().setImage(frame).setBoundingBox(box);
const parent = new VehicleDetection().setImage(frame).setBoundingBox(box).setConfidence(0.25);
parent.addChild(child).addChild(child);
child.addChild(parent);
await classChannel.send(encodeDetection(parent));
parent.setConfidence(0.75);
await classChannel.send(encodeDetection(parent));
