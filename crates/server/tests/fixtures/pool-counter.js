const owner = Access.current().executor.id;
let total = 0;
for (;;) {
    const request = await Channel.get("request").recv();
    if (owner !== Access.current().executor.id) throw Error("wrong instance");
    const label = Codec.unmarshal(request.getField("label"));
    const result = Codec.marshal(label + ":" + ++total);
    await Channel.get("reply").send(Message.builder().setField("result", result).build());
}
