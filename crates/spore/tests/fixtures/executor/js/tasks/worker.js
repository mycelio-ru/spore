import { increment } from "../counter";

const options = Instance.getVar("options");
if (!Instance.isRunning() || options.expected.pop() !== 17) {
    throw new Error("incorrect instance variables");
}
if (Instance.getVar("toString") !== undefined || globalThis.started || increment() !== 1) {
    throw new Error("unexpected shared state");
}
globalThis.started = true;
console.log("worker started", globalThis.started);
await Promise.resolve();
if (increment() !== 2) throw new Error("lost module state");
