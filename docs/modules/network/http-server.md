# HTTP server

Register a listener and map each route to a named JavaScript export. Spore checks the exports during startup. Each incoming request runs in a fresh instance. Start with the [runnable HTTP service](../../guides/http-service.md) for a single endpoint.

## Configuration

This example adds a file download to the echo service. Create `reports/latest.pdf` before starting the server. Save [the handlers](#js-api) in `operator.js` beside `config.toml`.

```toml
[logging]
level = "info"

[[volume]]
id = "reports"
path = "./reports"
read_only = true

[[module]]
name = "routes"
entrypoint = "operator.js"

[[http-server]]
id = "operator"
module = "routes"
listen = "127.0.0.1:8080"

[[http-server.endpoint]]
method = "POST"
path = "/echo/{label}"
handler = "echo"
timeout = "2s"
max_request_size = "8KiB"

[[http-server.endpoint]]
method = "GET"
path = "/reports/latest"
handler = "downloadReport"
```

| Server field | Type | Required | Default | Description |
|---|---|---|---|---|
| `id` | string | Yes | — | Unique server ID |
| `listen` | string | Yes | — | IP address and port |
| `module` | string | For JS routes | — | Registered module exporting the handlers |
| `timeout` | duration | No | `"10s"` | Positive deadline covering body read, execution and response transmission |
| `max_request_size` | byte size | No | `"1MiB"` | Positive request body limit |
| `max_in_flight` | integer | No | `16` | Positive limit on concurrent requests across this listener |

Each `[[http-server.endpoint]]` belongs to the preceding server. Supply the following three strings.

- `method` accepts `GET`, `HEAD`, `POST`, `PUT`, `PATCH`, `DELETE` and `OPTIONS`. A GET handler also handles HEAD unless you declare HEAD separately.
- `path` starts with `/` and contains no query or fragment. Use up to 25 unique parameter names, each occupying a full segment. For a given method, `/jobs/{id}` and `/jobs/{name}` conflict.
- `handler` names a case-sensitive function export. It may return a response directly or resolve a promise to one.

Routes can lower the server's `timeout` and `max_request_size`. Larger overrides fail validation. A server with only static files or an OpenAPI document can omit `module`.

### Permissions

JS handlers require the `bytes` [capability](../index.md#capabilities). The download also needs `volume` and permission to read `reports`. For [WebSocket routes](websocket.md#configuration), enable `websocket` too.

By default, the handler runs for an anonymous caller with no grants in strict mode. To require a bearer token, declare a [principal](../runtime/access.md#configuration) and set `clients` on that endpoint or WebSocket route. For example, append the following **to the download endpoint**, then declare the principal. Supply `REPORT_TOKEN` in the environment.

```toml
clients = [{ principal = "reader", token = "${REPORT_TOKEN}" }]

[[principal]]
id = "reader"

[[principal.access.volume]]
id = "reports"
actions = ["read"]
```

Use a nonempty list of principal and token pairs. Tokens must be unique within the list and contain only visible ASCII characters. A client sends `Authorization: Bearer <token>`. Authentication applies to the specific route.

### Static files and OpenAPI

Add these tables under the same server to serve files from a declared `www` [volume](../storage/volume.md) and to enable the generated specification.

```toml
[[http-server.static]]
path = "/ui"
volume = "www"
index = "index.html"
fallback = "index.html"

[[http-server.openapi]]
enabled = true
path = "/docs"
format = ["yaml", "json"]
```

A static mount requires a URL prefix and a volume ID. `index` defaults to `"index.html"`. The optional `fallback` serves an alternative file for missing paths, useful for client-side routing. Both names are paths inside the volume.

Use at most one OpenAPI table per server. Defaults are `enabled = false`, `path = "/"` and both formats. Specify a nonempty list of distinct formats. This example serves `/docs/openapi.yaml` and `/docs/openapi.json`. A conflicting GET or HEAD route prevents startup.

## JS API

```js
// operator.js
export function echo(request) {
    return { json: { label: request.params.label, value: request.json() } };
}

export function downloadReport() {
    return {
        headers: {
            "Content-Type": "application/pdf",
            "Content-Disposition": 'attachment; filename="latest.pdf"',
        },
        body: Volume.get("reports").get("latest.pdf"),
    };
}
```

Run `spore serve` and send the [guide's POST request](../../guides/http-service.md#try-a-request). The GET route returns the PDF as an attachment.

### Request

| Member | Value |
|---|---|
| `request.method`, `request.path` | Method and path without the query string |
| `request.params` | Decoded named path segments |
| `request.rawQuery`, `request.query` | Raw string after `?` and decoded, case-sensitive query pairs |
| `request.headers` | Case-insensitive header lookup |
| `request.body` | Immutable [Bytes](../data/bytes.md) |
| `request.text()`, `request.json()` | Synchronous UTF-8 or JSON decoding |

Header and query collections support `get(name)` for the first value and `getAll(name)` for all values. Missing keys give `undefined` and `[]` respectively. Iterate with `for (const [name, value] of request.query)` to preserve duplicates.

### Responses

Return an object with optional `status` (200–599, default 200) and `headers` (string-valued object or array of name/value pairs). Spore manages framing, length and connection headers. Choose one payload.

| Field | Accepted data |
|---|---|
| `json` | A [JSON-compatible value](../data/codec.md#accepted-values), including `null` |
| `body` | String, `Bytes`, `Uint8Array` or a [File](../storage/file.md) streamed by the transport |
| Neither | Empty response |

Statuses 204, 205 and 304 send no body. A slot remains occupied until completion or cancellation. Once response transmission starts, a failure can interrupt the stream. Spore does not replay the handler.

## Errors

| Symptom | Cause and action |
|---|---|
| Startup fails | Check the listening address, module, export names, duplicate routes and limits. `HttpModuleTimeoutError` (`HTTP_MODULE_TIMEOUT`) indicates that module validation exceeded its deadline. Check top-level initialization. |
| 400 | Malformed request or uncaught input `SyntaxError`. Check the encoding and body. |
| 401 | Missing or invalid credentials on a protected route. Check the route's client list. |
| 404 or 405 | Check the route path and method. |
| 413 | The body exceeds the selected route limit. Reduce the payload or review both limits. |
| 500 | Unhandled exception or invalid response before headers were sent. Check the server log and return only one payload field. |
| 503 | The listener has no free slots. Inspect slow handlers and response transfers. |

## See also

[Networking](index.md) · [HttpClient](http-client.md) · [WebSocket sessions](websocket.md) · [HTTP service](../../guides/http-service.md)
