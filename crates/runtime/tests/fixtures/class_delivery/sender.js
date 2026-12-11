import { VehicleDetection } from "examples/va/src/lib/vehicle/detection";
import { BoundingBox } from "examples/va/src/lib/detection";
import { classChannel } from "./transport.js";

const frame = (await Channel.get("input").recv()).getData();
frame.senderOnly = true;
const box = new BoundingBox(10, 20, 30, 40);
const child = new VehicleDetection().setImage(frame).setBoundingBox(box);
const parent = new VehicleDetection().setImage(frame).setBoundingBox(box).setConfidence(0.25);
parent.addChild(child).addChild(child);
child.addChild(parent);
const message = Message.builder().setData(parent).build();
const first = classChannel.send(message);
parent.setConfidence(0.75);
await first;
await classChannel.send(message);
