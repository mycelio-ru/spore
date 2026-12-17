import { sendReady } from "./client.js";

async function checkEcho() {
    const result = await sendReady();
    if (result.label !== "test" || result.value.ready !== true) throw Error("unexpected echo");
}

await checkEcho();
const socket = await HttpClient.get("operator-api").connectWebSocket("/ws/events");
try {
    await checkEcho();
    await socket.send("ping");
    if (await socket.recv() !== "ping") throw Error("unexpected WebSocket message");
} finally {
    await socket.close();
}
console.log("project client checks passed");
