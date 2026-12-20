const input = Instance.getVar("input");
let frame = (await Channel.get(input).recv()).getField("frame");
if (frame.owner !== undefined) throw Error("shared wrapper");
if (frame.width !== 2 || frame.height !== 1 || frame.format !== "rgb8") throw Error("incorrect metadata");
if (Reflect.set(frame, "width", 99)) throw Error("mutable frame width");
const tensor = frame.toTensor();
if (tensor.toTypedArray().join() !== "1,4,2,5,3,6") throw Error("incorrect RGB to NCHW conversion");
const nhwc = frame.toTensor({dtype: "uint8", layout: "NHWC"});
const nchw = frame.toTensor({dtype: "uint8", layout: "NCHW"});
frame.owner = input;

if (input === "late") {
    const release = Channel.get("release");
    await release.send(Message.builder().build());
    await release.recv();
}
if (frame.owner !== input) throw Error("consumer wrapper was shared");
await Channel.get("result").send(Message.builder().setField("frame", frame).build());
frame = null;
if (input === "late") await Channel.get("release").recv();
if (nhwc.shape.join() !== "1,1,2,3" || nhwc.toTypedArray().join() !== "1,2,3,4,5,6" ||
    nchw.shape.join() !== "1,3,1,2" || nchw.toTypedArray().join() !== "1,4,2,5,3,6")
    throw Error("lost pixels after releasing the frame");
