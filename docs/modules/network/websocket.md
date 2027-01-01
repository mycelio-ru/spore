# WebSocketSession

Use a session to exchange complete text or binary messages over one connection. Spore handles message fragmentation and Ping/Pong frames. Both peers use the same JavaScript methods.

## Configuration

Add the following route under the listener in the [HTTP service](../../guides/http-service.md). The server module must export `events`. With an explicit capability list, enable `websocket` on the server and both `http_client` and `websocket` on an outbound client.

```toml
[[http-server.websocket]]
path = "/ws/events"
handler = "events"
max_sessions = 16
max_message_size = "64KiB"
```

| Name | Type | Required | Default | Description |
|---|---|---|---|---|
| `path` | string | Yes | — | Absolute route with the same parameter rules as [HTTP endpoints](http-server.md#configuration). A regular GET may use the same path. |
| `handler` | string | Yes | — | Export in the server's module |
| `clients` | array | No | Anonymous | Optional [bearer credentials](http-server.md#permissions) for this route |
| `max_sessions` | positive integer | No | `16` | Concurrent sessions on this route |
| `max_message_size` | positive byte size | No | `"1MiB"` | Maximum size of one complete message in either direction |

## JS API

### Server

Append this export to the server's `src/main.js`. An application can return an ordinary HTTP response before accepting the upgrade. Return `request.upgradeWebSocket(callback)` to accept the session.

```js
// events.js
export function events(request) {
    return request.upgradeWebSocket(async socket => {
        const message = await socket.recv();
        if (message !== null) await socket.send(message);
    });
}
```

The instance stays alive until the callback finishes or the session is canceled. Returning after the first echo starts a normal close. Use a receive loop if the connection must handle multiple messages.

### Client

In the second project from [HttpClient](http-client.md#configuration), replace `src/main.js` with this code. Restart the modified server first, then run the client. It prints `ping`.

```js
const socket = await HttpClient.get("operator-api").connectWebSocket("/ws/events");
try {
    await socket.send("ping");
    console.log(await socket.recv());
} finally {
    await socket.close();
}
```

`await client.connectWebSocket(path)` requires the client's `request` grant in strict mode. A relative path uses WS for an HTTP base and WSS for an HTTPS base. With WSS the transport verifies the certificate. The client limits each message in both directions with `max_response_size`.

### Session methods

| Call | Behavior |
|---|---|
| `await socket.send(message)` | Write a string, [Bytes](../data/bytes.md) or `Uint8Array`. Wait before reusing a mutable array. |
| `await socket.recv()` | Read a string or `Bytes`. A normal peer close yields `null`. Stop reading then. |
| `await socket.close()` | Start and await an orderly close. Use `finally` on the client to release the session when processing throws. |

### Concurrency and limits

The HTTP deadline covers the handshake. After upgrade, the route's session quota replaces the ordinary request slot. The writer can queue one message behind the current write. Await each send to let a slow reader limit the sending rate. A completed send indicates transport progress, without confirming application processing.

## Errors

| Symptom | Cause and action |
|---|---|
| HTTP 400, 401 or 426 | Check the handshake, bearer token and WebSocket version 13. |
| HTTP 503 | The session quota is full. Close unused connections before reconnecting. |
| Close code 1009 | Incoming message too large. Check both peers' limits. |
| `TypeError` | Check the upgrade callback, session object and outgoing message type. |
| `AccessDeniedError` (`ACCESS_DENIED`) | Check permission on the named client. |
| Rejected promise with `Error` | A broken connection can interrupt pending reads and writes. Release the session and open a new one if appropriate. |

## See also

[Networking](index.md) · [HTTP server](http-server.md) · [HttpClient](http-client.md)
