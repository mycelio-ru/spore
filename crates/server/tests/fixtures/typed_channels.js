const check = (v, why) => { if (!v) throw Error(why); };
const bytes = Bytes.copyFrom(new Uint8Array([3, 5]));
const tensor = Tensor.fromTypedArray(new Float32Array([0,1,2,3,4,5]), [2,3]).slice([[0,2],[1,3]]);
const image = Image.fromTensor(Tensor.fromTypedArray(new Uint8Array([1,2,3]),[1,1,1,3]),{layout:"NHWC"});
const builder = Message.builder().setField("saved",bytes);
try { builder.setField("tensor",tensor); throw Error("Message accepted tensor"); }
catch (e) { check(e instanceof TypeError, "wrong field error"); }
check(builder.build().getField("saved").byteLength === 2, "lost previous field");

const attempt = Channel.get("attempt");
const restarted = attempt.tryRecv() !== undefined;
for (const [kind, value, verify] of [
    ["message", Message.builder().build(), v => v.getField("empty") === undefined],
    ["bytes", bytes, v => v.toUint8Array().join() === "3,5"],
    ["tensor", tensor, v => v.shape.join() === "2,2" && v.toTypedArray().join() === "1,2,4,5"],
    ["image", image, v => v.toTensor().toTypedArray().join() === "1,2,3"]
]) {
    const open = name => Channel.get(kind + "_" + name);
    const closed = (name, op) => e => e instanceof ChannelClosedError && e instanceof SporeError && e instanceof Error &&
        e.code === "CHANNEL_CLOSED" && e.source === "channel" && e.details.channelId === e.channelId &&
        e.channelId === kind + "_" + name && e.channelType === kind && e.operation === op &&
        e.generation === undefined && e.name === "ChannelClosedError" && e.message.includes(e.channelId);
    const rejected = async (p,test) => check(await p.then(() => false,test),kind + " wrong rejection");
    const q = open("direct");
    if (restarted) {
        check(open("cancel").tryRecv() === undefined, "abandoned writer " + kind);
        await rejected(q.recv(), closed("direct","recv"));
        continue;
    }
    check(q.type === kind && q.canClose && q.tryRecv() === undefined,kind);
    check(!Reflect.set(q,"type","wrong") && !Reflect.set(q,"canClose",false),"writable metadata");
    await q.send(value);
    await rejected(q.send(kind === "bytes" ? image : bytes),e => e instanceof TypeError);
    open("direct").close();
    q.close();
    check(q.canClose && verify(q.tryRecv()), "drain " + kind);
    await rejected(q.recv(),closed("direct","recv"));
    await rejected(q.send(value),closed("direct","send"));
    try { q.tryRecv(); throw Error("missing sync EOF"); }
    catch (e) { check(closed("direct","tryRecv")(e),"bad sync EOF"); }

    const stats = await Metric.get("system").gather();
    const read = key => stats.find(f => f.name === "spore_channel_" + key)
        .metrics.find(m => m.labels.channel === kind + "_direct").value;
    check(read("accepted_total") === 1 && read("delivered_total") === 1 &&
        read("dropped_total") === 0 && read("queue_depth") === 0, "traffic " + kind);

    const pending = open("pending");
    const blocked = pending.send(value);
    pending.close();
    await rejected(blocked,closed("pending","send"));

    const src = open("source"), left = open("left"), right = open("right");
    check(src.type === kind && src.canClose && !left.canClose && !right.canClose,"authority");
    try { left.close(); throw Error("unauthorized close"); }
    catch (e) { check(e instanceof TypeError && e.message.includes(kind + "_left"),"bad access error"); }
    await rejected(src.recv(), e => e instanceof TypeError);
    await src.send(value);
    src.close();
    check(left.tryRecv() === undefined,"partial fanout");
    const first = await right.recv();
    if (kind === "bytes") first.toUint8Array().fill(0);
    check(verify(first), "first branch " + kind);
    // Catch only input EOF. A closed output must remain visible to the caller.
    const forward = async () => {
        let v;
        try { v = await left.recv(); }
        catch (e) { if (closed("left","recv")(e)) return; throw e; }
        check(verify(v), "second branch " + kind);
        await q.send(v);
    };
    await rejected(forward(), closed("direct","send"));
    await forward();
    await rejected(right.recv(),closed("right","recv"));
    await rejected(left.recv(),closed("left","recv"));
    open("cancel").send(value);
}
if (!restarted) {
    await attempt.send(Message.builder().build());
    throw Error("restart with pending writes");
}
