# MCP

Use an external tool through the same [Tool API](tool.md) as a local handler. To let another process use your local tools, publish an explicit list on an HTTP server.

## Import over HTTP

In the consuming project, give the remote tool a local ID. Set `WAREHOUSE_TOKEN` in the environment. This example connects to the [publisher below](#configuration).

```toml
[[http-client]]
id = "warehouse"
base_url = "http://127.0.0.1:8090/"
headers = { Authorization = "Bearer ${WAREHOUSE_TOKEN}" }

[[tool]]
id = "warehouse_stock"
http_client = "warehouse"
mcp = { url = "mcp", tool = "check_stock" }
```

```js
const stock = Tool.get("warehouse_stock");
const definition = await stock.definition();
const result = await stock.call({sku: "A-17"});
console.log(result.count);
```

Use the local ID for tool lists and permissions. Grant `view` for discovery and `call` for execution. Both agent and initiator need both for an agent task. Spore handles the transport without granting direct JS access to the named [HTTP client](../network/http-client.md).

- Supply a full URL or a path relative to the named client's `base_url` on the same origin. Use HTTPS except for loopback HTTP. Let Spore set `Mcp-*` headers.
- `mcp.tool` is a nonempty remote name up to 512 bytes. Omit `handler`, `input_schema`, `capabilities` and `context`. Spore follows `nextCursor` for up to 64 pages of `tools/list` for an exact match and caches each declaration's schema until restart. A local description overrides the remote one.
- `definition()` returns a promise. You can call directly without requesting the definition first. After validation, checks and approvals, Spore sends `tools/call`. Task context stays local. HTTP arguments marked `x-mcp-header` also appear in the designated headers.
- The client accepts JSON and SSE. It prefers `structuredContent`, validating an advertised `outputSchema`. Otherwise it returns a single text item as a string or the ordered `content` array.
- Connection establishment can retry after 50 and 150 ms within the deadline. Spore never retries a dispatched call. A lost response or mismatched ID can give `UNKNOWN_TOOL_RESULT`. Remote `isError` gives `TOOL_EXECUTION_FAILED` without the remote body.

## Import over stdio

Use `command` instead of `url` and omit `http_client`. Only stdio accepts `args`, defaulting to `[]`.

```toml
[[tool]]
id = "search_catalog"
timeout = "30s"
[tool.mcp]
command = "/opt/catalog/bin/catalog-mcp"
args = ["--readonly"]
tool = "search"
```

The first discovery or call starts the program as the Spore user in the configuration directory. Spore passes arguments directly and inherits only `PATH`. Bare commands use `PATH`. Relative paths with a directory resolve from the configuration directory. Run only trusted programs.

Identical commands and arguments share a process and serialize requests, including across tool IDs. Queue time counts toward the timeout. Use separate processes to isolate client state. Each UTF-8 line carries one JSON-RPC message. A response including notifications and separators must fit in 1 MiB. Spore ignores stderr.

On cancellation Spore attempts `notifications/cancelled` and closes the connection. On shutdown it closes stdin and waits up to 500 ms before terminating the child. After disconnection the next request can start a fresh process with the cached schema.

## Configuration

In the publishing project, add this configuration alongside the local `check_stock` declaration. The five fields of `[[mcp]]` are required.

```toml
[[http-server]]
id = "tools"
listen = "127.0.0.1:8090"

[[principal]]
id = "warehouse_reader"
[[principal.access.tool]]
id = "check_stock"
actions = ["view", "call"]

[[mcp]]
id = "warehouse"
http_server = "tools"
path = "/mcp"
tools = ["check_stock"]
clients = [{ principal = "warehouse_reader", token = "${WAREHOUSE_TOKEN}" }]
```

Choose a fixed path clear of other routes and static prefixes. Publish unique local module or instance tools with object arguments. Remote re-export and header-mapped schemas are unsupported. Use a protected HTTPS endpoint for external access. Spore rejects POST requests with `Origin`.

In strict mode grant each principal both `view` and `call`. With access off or permissive, a valid client token admits the client to the entire published list.

### Request format

Spore accepts Streamable HTTP POSTs with one JSON response per request, without an initial `initialize`. Replace the token in this example before sending.

```http
POST /mcp HTTP/1.1
Host: 127.0.0.1:8090
Authorization: Bearer REPLACE_WITH_SECRET
Content-Type: application/json
Accept: application/json, text/event-stream
MCP-Protocol-Version: 2026-07-28
Mcp-Method: tools/call
Mcp-Name: check_stock

{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "_meta": {
      "io.modelcontextprotocol/protocolVersion": "2026-07-28",
      "io.modelcontextprotocol/clientCapabilities": {}
    },
    "name": "check_stock",
    "arguments": { "sku": "A-17" }
  }
}
```

`server/discover` reports the version and tool support. `tools/list` returns visible definitions in ID order. Both take only `_meta` in `params` and the matching `Mcp-Method` without `Mcp-Name`.

`tools/call` rechecks access and matches version, method and name against the body. Hidden and unknown names both produce `-32602`. The call runs outside a task under normal hooks and limits. Required approval blocks it. Read `result.structuredContent` for JSON or `result.content` for text. A failure sets `result.isError` and includes the Spore code.

## Recovery

During [task recovery](task.md#recovery), keep the remote name, transport settings, tool policy and schemas compatible. Spore can refresh discovery and compare input and output contracts before dispatch. A mismatch fails with `RECOVERY_FAILED`. A dispatched call with no confirmed outcome gives `UNKNOWN_TOOL_RESULT`. A restarted stdio process cannot restore its previous in-memory state.

## See also

[Agents](index.md) · [Tool configuration](tool.md#configuration) · [HTTP server](../network/http-server.md)
