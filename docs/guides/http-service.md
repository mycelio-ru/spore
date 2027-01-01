# Serve a JSON endpoint

[Example project](../../examples/projects/http-service/)

Send a job to `POST /echo/test` and read its label and payload back. You need Spore, a free loopback port 8080, and an HTTP client such as curl. No database or external server is required.

## Bind a route to an export

From the repository root, open `examples/projects/http-service/`. The project's `config.toml` maps an HTTP method and a path to a JavaScript export.

```toml
[logging]
level = "info"

[runtime]
module_dir = "./src"

[[module]]
name = "api"
entrypoint = "main.js"

[[http-server]]
id = "local"
listen = "127.0.0.1:8080"
module = "api"

[[http-server.endpoint]]
method = "POST"
path = "/echo/{label}"
handler = "echo"
max_request_size = "4KiB"
```

The server selects the module `api`. Each matching request starts a fresh instance, so this project needs no `[[instance]]` group. The route captures one path segment as `label` and accepts up to 4,096 bytes in the request body.

## Return JSON

In `src/main.js`, use the same export name as `handler` in the route.

```js
export function echo(request) {
    return { json: { label: request.params.label, value: request.json() } };
}
```

`request.json()` parses the body synchronously. The `json` field in the return value tells Spore to encode the response. The default status is 200.

## Try a request

Start the service from the project directory and keep it running.

```sh
spore serve
```

In a second terminal, send a JSON object.

```sh
curl -i -H 'Content-Type: application/json' -d '{"ready":true}' http://127.0.0.1:8080/echo/test
```

Expect HTTP 200 and this response body.

```json
{"label":"test","value":{"ready":true}}
```

Change `test` in the URL to `batch`. The response label changes while the payload stays the same.

## Check failure cases

| Change | Expected status | Why |
|---|---|---|
| Replace the body with `'{'` | 400 | The handler lets the input decoding error propagate. |
| Send a body larger than 4,096 bytes | 413 | The route rejects it before calling the handler. |
| Run `curl -i http://127.0.0.1:8080/echo/test` | 405 | This path accepts POST only. |

Press Ctrl+C in the first terminal. For authentication, static files and generated OpenAPI documents, see [HTTP server](../modules/network/http-server.md). To call this route from another Spore module, see [HttpClient](../modules/network/http-client.md).
