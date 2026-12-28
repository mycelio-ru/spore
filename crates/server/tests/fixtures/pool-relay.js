export function check(event) {
    if (event.instance.groupId !== "counter" || event.subject !== Access.current().executor.id)
        return event.deny("wrong instance");
    return event.allow();
}

export async function count(request) {
    const owner = Access.current().executor.id;
    const message = Message.builder().setField("label", Codec.marshal(request.params.label)).build();
    await Channel.get("request").send(message);
    const reply = await Channel.get("reply").recv();
    if (owner !== "principal:alice" || owner !== Access.current().executor.id)
        throw Error("wrong caller");
    return {body: Codec.unmarshal(reply.getField("result"))};
}
