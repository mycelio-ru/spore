# HttpClient

Configure a destination once and reuse it across instances. A named client combines a base URL, headers, a deadline and a response size limit.

## Configuration

Run the [HTTP service](../../guides/http-service.md) in one terminal. In a separate copy of [Hello World](../../getting-started.md), append this declaration to `config.toml`.

```toml
[[http-client]]
id = "operator-api"
base_url = "http://127.0.0.1:8080/"
headers = { Accept = "application/json" }
timeout = "10s"
max_response_size = "1MiB"
```

| Name | Type | Required | Default | Description |
|---|---|---|---|---|
| `id` | string | Yes | — | Unique client name |
| `base_url` | string | No | Unset | Absolute HTTP or HTTPS base. Without it, supply a full URL at each call. |
| `headers` | table or pairs | No | Empty | String values. Use pairs for repeated headers. |
| `timeout` | duration | No | `"10s"` | Positive deadline from connection through receipt of the body |
| `max_response_size` | byte size | No | `"1MiB"` | Positive limit for the full response body |

With a base, use a relative path or a full URL with the same scheme, host and port. Set a trailing slash when the base represents a directory. For example, `echo/test` under `http://127.0.0.1:8080/v1/` resolves to `/v1/echo/test`. A leading slash starts at the origin root.

The transport reserves `connection`, `keep-alive`, `proxy-connection`, `transfer-encoding`, `upgrade`, `te`, `trailer`, `host` and `content-length`.

## JS API

Save this helper as `src/client.js` in the second project.

```js
// client.js
export async function sendReady() {
    const client = HttpClient.get("operator-api");
    const response = await client.request("echo/test", {
        method: "POST",
        json: { ready: true },
    });
    if (!response.ok) throw Error("HTTP " + response.status + " " + response.text());
    return response.json();
}
```

Replace `src/main.js` and run `spore serve`. Expect `test true`.

```js
import { sendReady } from "./client.js";

const result = await sendReady();
console.log(result.label, result.value.ready);
```

`HttpClient.get(id)` selects the handle synchronously. `await client.request(url, options?)` sends one request. The URL is a required string. The options object accepts the following fields.

| Option | Default | Meaning |
|---|---|---|
| `method` | `"GET"` | HTTP method string |
| `headers` | Client defaults | Object of strings or pairs. Values replace configured headers with the same name. |
| `query` | No additions | Object of strings or pairs such as `[["tag", "a"], ["tag", "b"]]` appended to the URL query |
| `json` or `body` | Empty | Choose one. Uses the same [payload types](http-server.md#responses) as server responses. |

The result exposes numeric `status`, boolean `ok` (200–299), `headers` with `get` and `getAll`, and a `body` of type [Bytes](../data/bytes.md). Call `text()` or `json()` synchronously to decode it. Redirects are returned to the caller. Inspect `Location` before deciding whether to follow one. A 4xx or 5xx response also resolves the promise.

### Permissions

Enable `http_client` and grant `request` on `http-client:operator-api` in [strict mode](../runtime/access.md). Calls check permission again before sending. A file body also requires read access to its volume. For `client.connectWebSocket(path)` enable `websocket` and follow the [session example](websocket.md#client).

## Errors

| Exception | What to check |
|---|---|
| `ReferenceError` | Unknown or hidden client ID. Verify configuration and visibility. |
| `AccessDeniedError` (`ACCESS_DENIED`) | Check the caller and grants, including any file access. |
| `TypeError` | Invalid method, options, headers or payload. Supply one body representation. |
| `SyntaxError` | The received body is invalid UTF-8 or JSON. Check status and content type before decoding. |
| `Error` | URL, DNS, transport, certificate, timeout or size failure. Inspect the destination and limits. A failed response read does not prove that the server skipped the operation. |

## See also

[Networking](index.md) · [HTTP server](http-server.md) · [WebSocket sessions](websocket.md)
