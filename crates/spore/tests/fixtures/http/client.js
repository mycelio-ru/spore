function equal(actual, expected) {
    if (JSON.stringify(actual) !== JSON.stringify(expected)) {
        throw Error(`expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
    }
}

async function rejects(promise, match) {
    try { await promise; }
    catch (error) {
        if (!match || match.test(String(error))) return;
        throw error;
    }
    throw Error("expected request to reject");
}

async function verify() {
    try { HttpClient.get("absent"); throw Error("missing client returned"); }
    catch (e) { if (!(e instanceof ReferenceError)) throw e; }

    const api = HttpClient.get("api"), other = HttpClient.get("other");
    const free = HttpClient.get("free"), local = HttpClient.get("local");
    const origin = Instance.getVar("origin"), edge = Instance.getVar("edge");

    const peer = (await api.request("/peer")).text();
    equal((await local.request("peer")).text(), peer); // Same pool in the route's separate instance.
    if ((await other.request("/peer")).text() === peer) throw Error("shared pool across client IDs");

    const result = await api.request("echo?before=1", {method:"POST",
        headers:[["X-Tag", "new"], ["x-tag", ""]],
        query:[["tag","a"],["tag",""],["tag","б о"]], json:{count:17}});
    equal([result.status, result.ok, result.headers.get("X-Repeat"), result.headers.getAll("x-repeat")],
        [202, true, "one", ["one", "two"]]);
    equal([...result.headers].filter(([k]) => k === "x-repeat"), [["x-repeat","one"],["x-repeat","two"]]);
    const echo = result.json();
    equal(echo.path, "/v1/echo?before=1&tag=a&tag=&tag=%D0%B1+%D0%BE");
    equal(echo.method, "POST");
    equal(echo.tags, ["new", ""]);
    equal(echo.type, "application/json");
    equal(JSON.parse(echo.text).count, 17);
    equal(JSON.parse(result.text()), echo);
    equal(Codec.unmarshal(result.body), echo);

    const root = (await api.request("/echo", {query:{z:"",a:"+"}})).json();
    equal(root.path, "/echo?z=&a=%2B");
    equal(root.method, "GET");
    const repeat = ["r","1"];
    equal((await api.request("echo", {query:[repeat,repeat]})).json().path, "/v1/echo?r=1&r=1");
    equal(root.tags, ["a", "b"]);
    const configured = await other.request("echo", {method:"POST", body:"ёж"});
    equal(configured.json().type, "text/custom");
    equal(configured.json().tags, ["other"]);
    equal(configured.json().text, "ёж");

    const data = new Uint8Array([5,255,0,9]);
    const pending = api.request("/bytes", {method:"PUT", body:data.subarray(1,3)});
    data.fill(7);
    const binary = await pending;
    equal([...binary.body.toUint8Array()], [255,0]);
    try {binary.text(); throw Error("invalid UTF-8 accepted");}
    catch (e) { if (!(e instanceof SyntaxError)) throw e; }
    equal([...(await api.request("/bytes", {method:"POST",body:binary.body})).body.toUint8Array()], [255,0]);
    equal((await api.request("/bytes",{method:"POST",body:Volume.get("data").get("upload.txt")})).text(), "file contents");
    equal((await local.request("decode")).status, 500);

    for (const [path, status] of [["missing",404],["failure",503],["redirect",302]]) {
        const response = await free.request(origin + "/" + path);
        equal([response.status,response.ok], [status,false]);
        if (status === 302) equal(response.headers.get("location"), "/peer");
    }
    equal((await api.request(origin + "/peer")).text(), peer);
    await rejects(api.request(edge + "/foreign"), /origin/);
    await rejects(api.request(edge.replace(/^http:/, "") + "/foreign"), /origin/);
    await rejects(free.request("relative"));
    await rejects(free.request("file:///etc/hosts"));
    await rejects(api.request("echo",{headers:{"Content-Length":"4"}}));
    await rejects(api.request("echo",{json:null,body:"also set"}));
    await rejects(api.request("echo",{query:[["q",2]]}));
    await rejects(api.request("echo",{query:[["q","v","extra"]]}));
    const small = HttpClient.get("small");
    await rejects(small.request("/chunks"), /exceeds/);
    await rejects(small.request("/timeout"), /timed? ?out|timeout/i);
    await rejects(free.request(Instance.getVar("tls")), /certificat|unknownissuer/i);
    await rejects(free.connectWebSocket(Instance.getVar("tls").replace(/^https:/, "wss:")), /certificat|unknownissuer/i);
    await rejects(api.connectWebSocket(edge.replace(/^http:/, "ws:") + "/foreign"), /origin/);
    await rejects(free.request(edge + "/commit", {method:"POST",body:"accepted"}));
}

try { await verify(); console.log("client checks passed"); }
catch (e) { console.log("client checks failed", String(e)); throw e; }
