# Networking

A server receives requests at a listening address. A named client initiates requests to another service or to a local server. A WebSocket connection starts with an HTTP handshake and then carries messages in both directions.

| Goal | API |
|---|---|
| Route incoming requests to functions, serve files or expose an OpenAPI document | [HTTP server](http-server.md) |
| Call an endpoint, set headers and inspect status codes | [HttpClient](http-client.md) |
| Keep a connection open to send and receive messages | [WebSocketSession](websocket.md) |

Start with the [HTTP service guide](../../guides/http-service.md). A POST to `/echo/test` starts one handler instance. The handler gets `test` from the URL and the submitted object from the body. It returns a JSON response and finishes.

To try the same exchange from JavaScript, run the [client example](http-client.md#js-api) in a second project. The client can inspect a 400 response even when the server could not parse the input. If the connection fails before a response arrives, the client must handle a rejected promise instead.
