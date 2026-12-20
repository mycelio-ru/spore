let calls = 0;
const packet = () => Message.builder().build();

export async function echo(request) {
    ++calls;
    const label = request.params.label;
    const join = Channel.get("join");
    if (label === "second") await join.send(packet());
    else await join.recv();
    if (label === "fail") throw Error("failed on purpose");
    return {
        status: 201,
        headers: [["X-Reply", "one"], ["x-reply", "two"]],
        json: { calls, label, value: request.json(), method: request.method, path: request.path,
            raw: request.rawQuery, tags: request.query.getAll("tag"), first: request.query.get("tag"),
            fields: [...request.query], headers: request.headers.getAll("X-Probe"),
            firstHeader: request.headers.get("x-probe") }
    };
}

export function respond(r) {
    switch (r.params.mode) {
        case "json": return {json: r.json()};
        case "text": return {body: r.text()};
        case "caught": try { r.json(); } catch (e) { return {body: String(e instanceof SyntaxError)}; }
            return {};
        case "own": throw SyntaxError("application error");
        case "after": return Promise.resolve().then(() => r.json());
        case "bytes": return {body: r.body};
        case "view": return {body: r.body.toUint8Array().subarray(1, 3)};
        case "file": return {body: Volume.get("files").get("payload.bin")};
        case "missing": return {body: Volume.get("files").get("missing.bin")};
        case "empty": return {status: 204, body:"discarded"};
        case "private":
            try { Channel.get("private"); }
            catch (e) { if (e instanceof ReferenceError) return {status: 403}; throw e; }
            return {};
        case "length": return {headers: {"Content-Length":"123"}};
        case "duplicate": return {headers: {"X-Test":"a", "x-test":"b"}};
        case "newline": return {headers: {"X-Test":"a\rb"}};
        case "both": return {json:null, body:"ambiguous"};
        case "invalid": return {status:199};
        default: return {};
    }
}

export async function waitForMessage(r) {
    await Channel.get("calls").send(packet());
    console.log("waiting for", r.params.tag);
    await Channel.get("hold").recv();
    await Channel.get("late").send(packet());
    return {};
}

export function busy() {
    Channel.get("calls").send(packet());
    console.log("busy entered");
    const until = Date.now() + 2000;
    while (Date.now() < until) {}
    Channel.get("late").send(packet());
    return {};
}

export async function inspect() {
    const hold = Channel.get("hold");
    await hold.send(packet());
    let calls = 0;
    while (Channel.get("calls").tryRecv() !== undefined) ++calls;
    return {json: {calls, released: hold.tryRecv() !== undefined, late: Channel.get("late").tryRecv() !== undefined}};
}

export async function microtasks() {
    await Channel.get("calls").send(packet());
    const until = Date.now() + 2000;
    while (Date.now() < until) await Promise.resolve();
    await Channel.get("late").send(packet());
    return {};
}
