export function http(request) {
    return {body: request.params.name};
}

export function events(request) {
    const id = request.params.id;
    if (id === "stall") return new Promise(() => {});
    if (id === "denied") return {status: 403, body: "declined"};
    if (id === "js" && (request.headers.get("x-project") !== "test" ||
        request.headers.get("origin") !== "https://admin.example")) return {status: 403};
    return request.upgradeWebSocket(async socket => {
        try {
            for (;;) {
                const message = await socket.recv();
                if (message === null) { console.log("peer closed", id); return; }
                await socket.send(message);
                if (id === "once") return;
            }
        } catch (e) {
            console.log("socket rejected", id);
            throw e;
        }
    });
}
