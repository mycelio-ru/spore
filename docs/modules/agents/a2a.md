# A2A

Use A2A to run a task on a remote agent or expose a local agent to authenticated clients. Your JS code still uses [tasks](task.md) and [events](event.md). Spore handles the network exchange.

## Configuration

```toml
[[agent]]
id = "carrier"
description = "Look up a delivery date."

[agent.a2a]
card_url = "https://carrier.example/.well-known/agent-card.json"
# http_client = "external"
```

Omit the local `model`, `instruction`, `tools`, memory bindings and `expose`. A remote agent cannot be forked. For a named [HTTP client](../network/http-client.md), grant the agent `request` and match the card origin if setting `base_url`. Its configured headers go to both the card and the endpoint.

```js
const carrier = Agent.get("carrier");
const request = Task.builder().setMessage("When will order 42 arrive?").build();
const task = carrier.tasks.create(request);
carrier.run(task);
await task.wait();
if (task.status === "inputRequired") {
    const question = task.events.find({filter: e => e.type === "inputRequired"}).at(-1);
    console.log(question.data.question);
    await task.send({message: "Warehouse 2", callId: question.data.callId});
    await task.wait();
}
if (task.status === "completed") console.log(task.result.message.content);
```

Lookup and registration stay local. On first send, Spore caches the first `JSONRPC` interface for version `1.0` with the card's scheme, host and port. Use HTTPS except for loopback or localhost HTTP. Redirects are disabled.

Use `task.delegate(carrier)` for work owned by a different agent. Apply the usual [delegation grants](agent.md#delegation). Each send charges one step including observation and reconnection. Remote token counts are unknown. Spore sends the current turn and selected inputs. Local instructions, metadata, history and IDs stay local.

## Send versions

Supply the recipient as the second argument. In this example `context` holds a version accessible to `coordinator`.

```js
const carrier = Agent.get("carrier");
const file = context.artifacts.get("items.json", {version: 0});
const request = Task.builder()
    .setMessage("Check the items.")
    .setArtifacts([file], carrier)
    .build();
const task = coordinator.tasks.create(request);
task.delegate(carrier);
await task.wait();
```

A missing or mismatched recipient gives `ARTIFACT_REMOTE_UNSUPPORTED` before network access. The card's `defaultInputModes` must accept the MIME type. Wildcards are supported. Use a simple filename without path separators and a type without parameters. Unsupported parts give `A2A_UNSUPPORTED_PART`. Total bytes before encoding must fit `maxArtifactBytes`.

Spore verifies each checksum and sends the selected versions in order on the initial turn. Replies to questions carry only text. Deleting a local file cannot revoke the remote copy.

### Structured data

For `application/json`, Spore uses `data` if parsing and serializing preserves the bytes. Otherwise it uses Base64 `raw` to preserve formatting. Received `data` can be any JSON value. A string containing `"null"` and a JSON null are distinct. A missing type defaults to `application/json` for data and `application/octet-stream` for raw bytes.

## Observe a task

`a2aSend` records `messageId` before sending. A direct `Message` completes without `remoteId`. A remote `Task` supplies `remoteId` and `remoteContextId`. A later turn to the same executor can reuse the remote context. Inspect `a2aStatus` for state and IDs.

- Streaming peers receive `SendStreamingMessage`. Spore checks task and context IDs on SSE updates, appending fragments by `artifactId` when `append` is true. After a disconnect with a known ID it calls `GetTask`, tries `SubscribeToTask` once per step for active work, then polls. An unfinished final chunk (`lastChunk: false`) triggers a fresh snapshot.
- For other peers Spore sends `SendMessage` with `returnImmediately: true` and polls every 100 ms to one second. A network failure, HTTP 408, 429 or 5xx can trigger two `GetTask` retries. Spore never automatically repeats a send.
- A remote failure, rejection or cancellation maps to its local counterpart. An authorization request gives `A2A_UNSUPPORTED_STATE`. Answer forwarded questions on the [root task](task.md#questions-from-children).

### Result versions

On completion, Spore joins text artifacts with newlines or uses `status.message` text. A files-only answer can have empty `task.result.message.content`. Inspect `task.artifacts` and `context.artifacts` for [versions](artifact.md). Text, ordered raw chunks, one data value or one protected URL can form an artifact. Mixed formats, invalid Base64 and inconsistent chunk names or types block the whole set.

Names come from `name`, then an applicable `filename`, then `artifactId`. Inline message data defaults to `data.json`. Only complete results produce `artifact` events. Partial SSE updates do not create versions.

## Cancellation

After `await task.cancel()`, inspect `task.cancelStatus` on each remote task. The local parent can finish first.

| Value | Meaning |
|---|---|
| `undefined` | No cancellation status |
| `pending` | Waiting for an ID or response. Input is blocked. |
| `confirmed` | Remote cancellation succeeded |
| `rejected` | Refused or already complete. An available result survives. |
| `unsupported` | The peer lacks cancellation support |
| `unknown` | Remote execution may continue |

Spore checks a lost `CancelTask` response with `GetTask`. Local timeout and runtime shutdown cannot guarantee remote cancellation.

## Restart

Use the system database or a [journal](task.md#recovery) on the task owner. For delegation this is the local owner. Journal-only recovery cannot automatically resume local artifact references. Spore verifies the card endpoint and tenant again. A changed destination can cause `RECOVERY_FAILED`.

Before dispatch, a failed journal write blocks the send. After a possible send with no remote ID, `A2A_SEND_UNKNOWN` prevents replay. A known ID permits reconciliation with `GetTask`. An unchanged question after a lost continuation can also cause `A2A_SEND_UNKNOWN`. Pending questions keep their deadlines. Check an unresolved cancellation separately.

## Publish an agent

Add a local [chat model](../inference/llm.md) named `assistant` and set `WAREHOUSE_TOKEN`. Merge the global access table with the existing policy.

```toml
[access]
mode = "strict"

[[http-server]]
id = "agents"
listen = "127.0.0.1:8080"

[[principal]]
id = "warehouse_client"
[[principal.access.agent]]
id = "warehouse"
actions = ["view", "run", "send", "manage"]
[[principal.access.tool]]
id = "request_input"
actions = ["view", "call"]

[[agent]]
id = "warehouse"
name = "Warehouse"
description = "Select a warehouse for shipping"
model = "assistant"
instruction = "Use request_input if the warehouse is unknown."
tools = ["request_input"]
[[agent.access.model]]
id = "assistant"
actions = ["run"]
[[agent.access.tool]]
id = "request_input"
actions = ["view", "call"]

[[agent.expose]]
http_server = "agents"
path = "/a2a"
card_path = "/.well-known/agent-card.json"

[[agent.expose.clients]]
principal = "warehouse_client"
token = "${WAREHOUSE_TOKEN}"

[[agent.expose.skills]]
id = "shipping"
name = "Shipping"
description = "Select a warehouse"
tags = ["warehouse"]
```

Each exposure requires `http_server`, `path` and a nonempty client list. Give the public card and RPC endpoint distinct, unused fixed paths. The example uses the default `card_path`. The card name defaults to the agent ID and the description to its name. Each skill needs a unique ID, name, description and string tags. Optional `examples` is an array of strings.

By default Spore builds the endpoint from HTTP, `listen` and `path`. Behind a TLS proxy set `public_url` to the external HTTPS address with the same path, a nonzero port and no query. The server does not infer it from `Host`.

POST JSON-RPC 2.0 to `/a2a` with `Content-Type: application/json`, `Authorization: Bearer <token>` and `A2A-Version: 1.0`. A client can supply `?A2A-Version=1.0` instead. Missing or incompatible versions give `-32009`. Invalid tokens give HTTP 401 in every mode. Insufficient strict grants give HTTP 403.

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "SendMessage",
  "params": {
    "message": {
      "role": "ROLE_USER",
      "messageId": "order-42-1",
      "parts": [{"text": "Prepare shipment for order 42"}]
    }
  }
}
```

| Method | Strict grants | Usage |
|---|---|---|
| `SendMessage` or `SendStreamingMessage` | `view`, `run` | Start a task with optional `message.contextId` |
| Same methods with `message.taskId` | `view`, `send` | Answer a pending question |
| `GetTask` | `view` | Read `params.id` |
| `SubscribeToTask` | `view` | Follow an active ID. A closed subscription can give `-32004`. |
| `CancelTask` | `view`, `manage` | Request cancellation. A noncancelable task gives `-32002`. |

Read `result.task` or consume SSE events carrying `result.task`, `result.statusUpdate` and `result.artifactUpdate`. Use a new `messageId` for each turn. Repeating an identical turn with the same ID returns current state within that agent and initiator. Changed input gives `-32602`. Foreign or cleaned-up tasks give `-32001`. System storage preserves duplicate detection across restarts.

By default use server-issued context UUIDs. With `accept_client_contexts = true` you can send names of up to 512 UTF-8 bytes without control characters. UUIDs remain reserved. Each agent and principal has its own mapping. To answer a question omit `contextId` or reuse the original.

### Receive attachments

Set `artifact_input_modes` on the exposure to additional MIME types, for example `["application/json"]`. Both artifact mode lists default to empty. Text is always included. Send required text and optional files on the first turn only. Use `data` for JSON or `raw` with Base64 bytes, `mediaType` and `filename`. Incoming URLs are unsupported.

Spore checks decoded sizes against artifact limits. HTTP request size also includes encoding overhead. Unsupported parts can give `-32005`. Allow [artifact tools](artifact.md#built-in-tools) to read inputs, for example `{"artifact":"items.json","version":0,"input":true}`.

### Publish results

Set `artifact_output_modes` to add MIME types to the card’s `defaultOutputModes` and allow `artifact_publish`. Grant the agent and initiator tool access and `view` and `emit` on the owner. The model can create a version with `artifact_create` and publish its exact name and version. Only current task outputs qualify. Path separators and the reserved `answer.txt` are forbidden. Total selected bytes must fit `max_artifact_size`.

Clients can narrow `acceptedOutputModes` in `params.configuration`. A nonempty list must allow plain text or the server returns `-32005`. Published files accompany `answer.txt`. Publishing does not pin them. A deleted version is skipped and a corrupt read can give `-32603`.

### Protected links

With output modes enabled, set `artifact_inline_size = "64KiB"` to return a link for larger files. Zero links every nonempty file. Omitting it keeps files inline. `answer.txt` always stays inline.

GET the exact URL with the original bearer token and `view`. Preserve the query through proxies and exclude it from logs. A link lasts five minutes. Request `GetTask` again after expiration or restart. Expect 401 for invalid credentials, 403 for missing grants, 404 for inaccessible files and 500 for failed integrity checks.

Spore downloads only matching server URLs for the exact origin, RPC path, task and artifact. It checks status, type, total `maxArtifactBytes` and the client's per-response limit. A failed download rejects the set. Both sides still buffer the entire file.

## Connection errors

| Error | What to check |
|---|---|
| `A2ANoInterfaceError` (`A2A_NO_INTERFACE`) | Compare the card and RPC origins, protocol and version. |
| `A2AHttpError` (`A2A_HTTP_ERROR`) | Inspect the status, client headers and published path. |
| `A2ATransportError` (`A2A_TRANSPORT_ERROR`) | Check reachability and any known remote task ID before sending another turn. |

## See also

[Agents](index.md) · [Delegation](agent.md#delegation) · [Permissions](../runtime/access.md)
