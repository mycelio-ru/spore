const loadedBy = Access.current().initiator.id;

function identity(request) {
    const { initiator, caller, executor } = Access.current();
    if (loadedBy !== initiator.id || caller.id !== loadedBy || executor.id !== loadedBy ||
        request.headers.getAll("authorization").length) throw Error("wrong request identity");
    return initiator.id;
}

export async function exchange(request) {
    const id = identity(request);
    const agent = Agent.get("helper");
    const mine = agent.tasks.create(Task.builder().setMessage(id).build());
    const [outgoing, incoming] = id === "principal:alice" ? ["a", "b"] : ["b", "a"];
    const ids = { task: mine.id, context: mine.contextId, initiator: id };
    await Channel.get(outgoing).send(Message.builder().setField("ids", Codec.marshal(ids)).build());
    const other = Codec.unmarshal((await Channel.get(incoming).recv()).getField("ids"));
    if (identity(request) === other.initiator) throw Error("identity changed after await");
    if (id === "principal:alice") Model.get("chat");
    else {
        try {
            Model.get("chat");
            throw Error("inherited sender's rights");
        } catch (e) {
            if (!(e instanceof ReferenceError)) throw e;
        }
    }
    for (const [collection, hidden, visible] of [
        [agent.tasks, other.task, mine.id], [agent.contexts, other.context, mine.contextId]
    ]) {
        try {
            collection.get(hidden);
            throw Error("foreign record visible");
        } catch (e) {
            if (!(e instanceof ReferenceError)) throw e;
        }
        let count = 0;
        collection.find({filter: item => {
            if (item.id !== visible) throw Error("foreign record passed to predicate");
            count++;
            return true;
        }});
        if (count !== 1) throw Error("expected one record");
    }
    await mine.cancel();
    return {body: mine.id};
}

export function session(request) {
    return request.upgradeWebSocket(async socket => {
        await socket.recv();
        const [task] = Agent.get("helper").tasks.find();
        await socket.send(identity(request) + "/" + task.id);
        const agent = Agent.get("helper");
        const draft = agent.tasks.create(Task.builder().setMessage("idle").build());
        const queued = agent.tasks.create(Task.builder().setMessage("queued").build());
        await agent.pause();
        agent.run(queued);
        await queued.pause();
        await agent.resume();
        await socket.send("paused");
        await socket.recv();
        await queued.resume();
        await queued.wait();
        if (queued.status !== "failed" || queued.error.code !== "ACCESS_DENIED" ||
            queued.events.find().some(e => e.type === "modelStart")) throw Error("resumed without run");
        const history = draft.events;
        const cursor = history.subscribe({after: history.find().at(-1).id});
        const waiting = cursor.next();
        await socket.send(draft.id);
        for (const read of [() => waiting, () => cursor.next(), () => history.find(),
                            () => agent.stats, () => draft.status]) {
            try {
                await read();
                throw Error("read after revocation");
            } catch (e) {
                if (!(e instanceof AccessDeniedError)) throw e;
            }
        }
        if (Access.current().can("agent:helper", "view")) throw Error("stale grant");
        await socket.send("revoked");
    });
}

export function publicRoute(request) {
    return {body: loadedBy + "/" + request.headers.get("authorization")};
}
