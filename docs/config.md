# Configure Spore

`spore serve` reads `config.toml` in the current directory unless you [select another file](cli.md#serve). Start with [Hello World](getting-started.md) for a runnable project. Use the [complete configuration](#complete-configuration) to see how all declaration types fit together.

## Structure

A project needs a `[logging]` table. Add resources with repeated tables such as `[[channel]]`. A nested table belongs to the most recent matching parent. For example, these settings belong only to `greeters`.

```toml
[logging]
level = "info"

[[module]]
name = "hello"
entrypoint = "hello.js"

[[instance]]
id = "greeters"
module = "hello"

[[instance.vars]]
recipient = "World"
```

The module's `name`, a pipe's `src`, and other declarations' `id` values must be unique within their own kind. The same ID can name resources of different kinds. References can point forward. Keys are case-sensitive. Some sections ignore unknown keys, so check the spelling even if the file loads.

## Paths

Spore resolves `runtime.module_dir`, volume paths, model files, plugins, and schema files relative to the directory containing the TOML file. The module `entrypoint` is relative to `module_dir`. See [how imports work](engine.md#load-code).

For example, with `--config demo/config.toml`, `module_dir = "./src"` and `entrypoint = "hello.js"`, Spore opens `demo/src/hello.js`.

## Environment variables and units

Spore parses TOML, expands `${NAME}` once inside string values, then validates the result against the field type. A missing variable stops loading. An empty value is valid only where the field allows it. Write `$${NAME}` to keep the literal `${NAME}`. Substitution does not change keys or external files.

```toml
[[http-client]]
id = "provider"
base_url = "https://${HOST}/v1/"
timeout = "${TIMEOUT}"
headers = { Authorization = "Bearer ${TOKEN}" }
```

Set `TIMEOUT` to a duration such as `10s`. For typed fields, pass numbers and booleans as `32` or `true` and whole string lists as a JSON array. Quotes and newlines in values stay data. Variables inside arbitrary tables such as `instance.vars` remain strings.

| Quantity | Accepted units | Example |
|---|---|---|
| Time | `ms`, `s`, `m`, `h`, `d` | `"1.5s"` is 1,500 milliseconds |
| Size | `B`, `KB`, `MB`, `GB`, `TB`, `KiB`, `MiB`, `GiB`, `TiB` | `"1Ki"` and `"1KiB"` are both 1,024 bytes |
| Frequency | `Hz`, `kHz`, `MHz`, `GHz` | `"44.1kHz"` is 44,100 Hz |

Use a whole number for sizes. Durations and frequencies must resolve to whole milliseconds and hertz. Individual fields can impose tighter bounds.

## Global settings

### Logging

`[logging]` is required. Set `level = "info"` to see [console output](modules/runtime/console.md) and instance events. The default filter string is empty. To increase detail for the runtime, use `level = "info,runtime=debug"`.

### Runtime

| Field in `[runtime]` | Default | Meaning |
|---|---|---|
| `module_dir` | Configuration directory | Base directory for JavaScript entry points |
| `instance_threads` | Automatic | Positive integer specifying the shared worker pool size |
| `max_temporary_agents` | `32` | Maximum number of temporary agents |
| `artifact_volume` | Unset | ID of the writable volume for shared artifacts |
| `embedding_model` | Unset | ID of the [embeddings model](modules/inference/embeddings.md) for memory |
| `database` | Unset | System database for agent state and memory |

Automatic pool sizing takes the smaller of the available logical CPUs and the sum of group maxima. If CPU detection fails, Spore uses one CPU for this calculation. With zero total capacity, it starts no instance workers. An explicit thread count overrides the automatic cap when capacity is positive. See [scheduling](engine.md#scheduling).

### Runtime database

`[runtime.database]` opens an external system connection. Supply an absolute `endpoint` with a `ws`, `wss`, `http`, or `https` scheme. Set `username` and `password` together or omit both. Keep credentials out of the endpoint. The defaults are `namespace = "spore"` and `database = "main"`.

This table takes no `id`, `mode`, `path`, or `metrics`. Declare a separate `[[database]]` to use `Database.get()`. Configure [read retries](modules/storage/database.md#read-retries) in `[runtime.database.retry]`.

### Access

| Field in `[access]` | Values | Default |
|---|---|---|
| `mode` | `disabled`, `permissive`, `strict` | `disabled` |
| `audit` | `disabled`, `denied`, `all` | `denied` |

Use `permissive` to inspect policy decisions before enforcing them. Use `strict` to require grants for operations. See [roles, principals, and checks](modules/runtime/access.md).

### System metrics

`[system.metrics]` configures the `system` registry and its independent HTTP exporter.

| Field | Default | Meaning |
|---|---|---|
| `enabled` | `false` | Start the exporter |
| `listen` | `"127.0.0.1:9091"` | Bind address |
| `path` | `"/metrics"` | Absolute request path without a query or fragment |
| `collect_timeout` | `"2s"` | Positive collection timeout |
| `process` | `false` | Collect Spore process metrics on Linux |
| `prefix` | Unset | Prefix for metric names |
| `const_labels` | Empty | String labels shared across families. Names starting with `__` are reserved. |

For `registry.push()`, set an absolute HTTP or HTTPS `url` under `[system.metrics.push]`. Exclude credentials, query, and fragment from the URL. Supply both `username` and `password` for authentication. Push works independently of the exporter. See [metrics](modules/runtime/metric.md).

## Declaration map

Follow a declaration to its configuration details.

| Declaration | What it connects |
|---|---|
| [`[[module]]`](modules/runtime/instance.md#configuration) | A name and a JavaScript entry point |
| [`[[instance]]`](modules/runtime/instance.md#configuration) | A group, its module, variables and scheduling |
| [`[[channel]]`](modules/messaging/channel.md#configuration) | A typed stream of values |
| [`[[pipe]]`](modules/messaging/pipe.md#configuration) | A source channel and one or more destinations |
| [`[[volume]]`](modules/storage/volume.md#configuration) | A filesystem directory |
| [`[[database]]`](modules/storage/database.md#configuration) | A named database connection |
| [`[[model]]`](modules/inference/model.md#configuration) | An ONNX file, chat model, or embeddings provider |
| [`[[agent]]`](modules/agents/agent.md#configuration) | A local agent or remote A2A endpoint |
| [`[[memory]]`](modules/agents/memory.md#configuration) | Stored notes, models and the system database |
| [`[[tool]]`](modules/agents/tool.md#configuration) | A module, instance group or external MCP tool |
| [`[[mcp]]`](modules/agents/mcp.md#configuration) | Tools exposed by an HTTP server |
| [`[[http-client]]`](modules/network/http-client.md#configuration) | An outbound client with a base URL and limits |
| [`[[http-server]]`](modules/network/http-server.md#configuration) | An address, routes, handlers and static files |
| [`[[role]]`](modules/runtime/access.md#configuration) | A named set of grants |
| [`[[principal]]`](modules/runtime/access.md#configuration) | An identity with roles, grants and attributes |
| [`[[metrics]]`](modules/runtime/metric.md#configuration) | A named metrics registry |
| [`[[signal-device]]`](modules/signal/device.md#configuration) | A device or recording |
| [`[[signal-processor]]`](modules/signal/processor.md#configuration) | A DSP plugin and its parameters |
| [`[[audio-input]]`](modules/media/audio-input.md#configuration) | A PCM capture device |
| [`[[audio-output]]`](modules/media/audio-output.md#configuration) | An audio playback device |
| [`[[signal-graph]]`](modules/signal/graph.md#configuration) | Signal ports and channels |

## Complete configuration

The [complete TOML file](../examples/config/config.toml) shows every declaration type in a single project. Follow `incoming` through the pipe to `jobs`, then find the role that grants `workers` permission to read from it.

> [!IMPORTANT]
> This reference needs local resources. Supply `SPORE_DB_USER`, `SPORE_DB_PASSWORD`, `CATALOG_USER`, and `CATALOG_PASSWORD`. Replace `.example` hosts and `replace-me` tokens. Supply the handler code, models, volumes, recording, plugin, and devices you use. Keep the [lookup schema](../examples/config/schemas/lookup.json) at `schemas/lookup.json` relative to the TOML file.

```toml
# Spore configuration reference. See docs/config.md.
# Set paths, addresses, tokens, database credentials, plugins and devices before running.

# Global settings
[logging]
level = "info"

[runtime]
module_dir = "./src"
instance_threads = 2
max_temporary_agents = 32
artifact_volume = "state"
embedding_model = "vectors"

# Modules and instance groups
[[module]]
name = "worker"
entrypoint = "worker.js"

[module.js]
capabilities = ["console", "instance", "channel", "tool", "websocket"]

[module.js.limits]
max_call_depth = 128
max_pending_operations = 64
max_timers = 16
max_imports = 20
max_source_size = "1MB"
execution_timeout = "30s"

[[instance]]
id = "workers"
module = "worker"
roles = ["reader"]
tools = ["lookup"]

[[instance.vars]]
input = "jobs"
batch_size = 8

[instance.js]
capabilities = ["console", "instance", "channel", "tool"]

[instance.js.limits]
max_timers = 8

[[instance.scheduler]]
min = 1
max = 2

[instance.scheduler.restart]
policy = "on_failure"
delay = "1s"
max_retries = 3

[[instance.hooks.before_start]]
module = "worker"
handler = "checkStart"

# Channels and forwarding
[[channel]]
id = "incoming"
type = "message"
capacity = 8
policy = "block"
publish = true

[[channel]]
id = "jobs"
capacity = 4
publish = true

[[pipe]]
src = "incoming"
dst = ["jobs"]

# Volumes and databases
[[volume]]
id = "state"
backend = "fs"
path = "./data"
read_only = false

[[volume]]
id = "www"
path = "./public"
read_only = true

[runtime.database]
endpoint = "ws://127.0.0.1:8000"
namespace = "spore"
database = "main"
username = "${SPORE_DB_USER}"
password = "${SPORE_DB_PASSWORD}"

[[database]]
id = "catalog"
mode = "external"
endpoint = "ws://127.0.0.1:8000"
namespace = "spore"
database = "catalog"
username = "${CATALOG_USER}"
password = "${CATALOG_PASSWORD}"

# The same keys apply to [runtime.database.retry].
[database.retry]
enabled = true
max_attempts = 3
initial_delay = "50ms"
max_delay = "500ms"
multiplier = 2
jitter = true

# Access policy, roles and principals
[access]
mode = "strict"
audit = "denied"

[[role]]
id = "reader"

[[role.channel]]
id = "jobs"
actions = ["recv"]

[[role.tool]]
id = "lookup"
actions = ["view", "call"]

[[principal]]
id = "operator"
roles = ["reader"]
attributes = { team = "ops" }

[[principal.access.agent]]
id = "assistant"
actions = ["view", "run"]

# HTTP, WebSocket and static files
[[http-client]]
id = "provider"
base_url = "https://provider.example/v1/"
headers = { Accept = "application/json" }
timeout = "10s"
max_response_size = "1MiB"

[[http-server]]
id = "api"
listen = "127.0.0.1:8080"
module = "worker"
timeout = "10s"
max_request_size = "1MiB"
max_in_flight = 16

[[http-server.endpoint]]
method = "GET"
path = "/jobs/{id}"
handler = "getJob"
timeout = "3s"
max_request_size = "64KiB"
clients = [{ principal = "operator", token = "replace-me" }]

[[http-server.websocket]]
path = "/events"
handler = "events"
max_sessions = 16
max_message_size = "1MiB"
clients = [{ principal = "operator", token = "replace-me" }]

[[http-server.static]]
path = "/ui"
volume = "www"
index = "index.html"
fallback = "index.html"

[[http-server.openapi]]
enabled = true
path = "/docs"
format = ["yaml", "json"]

# Models
[[model]]
id = "vision"
engine = "onnxruntime"
path = "./models/vision.onnx"
provider = "cpu"
# With provider = "cuda", you can set device_id = 0.

[[model]]
id = "chat"
engine = "openai-chat"
http_client = "provider"
model = "chat-model"
# api_key = "replace-me"
stream = true
enable_thinking = false
max_context_tokens = 8192
token_counting = "auto"

[model.capabilities]
vision = false
audio = false
video = false
tools = true
parallel_tool_calls = false
structured_output = true

[model.limits]
max_concurrent_requests = 16
max_queue_size = 128

[model.retry]
max_attempts = 1
backoff = "500ms"
max_backoff = "10s"

[[model]]
id = "vectors"
engine = "openai-embeddings"
base_url = "https://provider.example/v1/"
model = "embedding-model"

# Tools and MCP
[[tool]]
id = "lookup"
module = "worker"
handler = "lookup"
description = "Find a record by key"
input_schema = "schemas/lookup.json"
capabilities = ["console"]
context = ["call_id", "remaining_ms"]
approval = "default"
timeout = "30s"
max_concurrent = 4

[tool.annotations]
read_only = true
destructive = false
open_world = false
sensitive = false
expensive = false

[[tool]]
id = "remote_lookup"
mcp = { tool = "lookup", url = "https://tools.example/mcp" }
# For stdio, replace the line above with the following setting.
# mcp = { tool = "lookup", command = "catalog-mcp", args = ["--stdio"] }

[[mcp]]
id = "published"
http_server = "api"
path = "/mcp"
tools = ["lookup"]
clients = [{ principal = "operator", token = "replace-me" }]

# Long-term memory
[[memory]]
id = "notes"

[memory.limits]
max_entries = 100000
max_entry_size = "64KiB"
max_storage_size = "1GiB"

[memory.extraction]
enabled = true
model = "chat"
triggers = ["task_completed"]
conflict = "append"
instruction = "Save only preferences the user has explicitly confirmed."

[memory.extraction.limits]
max_tokens = 4096
timeout = "30s"
max_concurrent_tasks = 1

# Agents, tasks and A2A
[[agent]]
id = "assistant"
name = "Assistant"
description = "Answers questions about the catalog"
model = "chat"
instruction = "Check your answers against the catalog."
tools = ["lookup"]
roles = ["reader"]
agents = [{ id = "expert" }]

[[agent.access.model]]
id = "chat"
actions = ["run"]

[[agent.access.memory]]
id = "notes"
actions = ["read", "write"]

[[agent.memory]]
id = "notes"
scope = "agent"
access = "read-write"
recall = "auto"
max_entries = 5
max_tokens = 512

[agent.context]
concurrency = "sequential"
max_tokens = 8192
reserve_tokens = 1639
strategy = "truncate"
compact_threshold = 0.8
compact_target = 0.5

[agent.limits]
max_concurrent_tasks = 8
max_queue_size = 100
queue_overflow = "reject"
max_steps = 32
max_tool_calls = 100
max_input_tokens = 49152
max_output_tokens = 16384
max_tokens = 65536
timeout = "5m"
input_timeout = "1h"
max_events = 10000
max_tool_result_size = "1MiB"
max_artifact_size = "10MiB"
max_storage_size = "256MiB"

[agent.permissions]
read_only = false
allow_destructive = true
allow_open_world = true

[agent.approval]
destructive = true
open_world = true
sensitive = false
expensive = false
timeout = "1h"
on_timeout = "reject"

[agent.input]
handler = "expert"

[agent.recovery]
volume = "state"

[agent.tasks]
max_count = 500
ttl = "30d"

[agent.artifacts]
persist = true
volume = "state"
max_versions = 3
max_count = 100
ttl = "7d"

[[agent.expose]]
http_server = "api"
path = "/assistant"
card_path = "/.well-known/agent-card.json"
public_url = "http://127.0.0.1:8080/assistant"
clients = [{ principal = "operator", token = "replace-me" }]
accept_client_contexts = false
artifact_input_modes = ["image/png"]
artifact_output_modes = ["application/json"]
artifact_inline_size = "64KiB"

[[agent.expose.skills]]
id = "catalog"
name = "Search"
description = "Search the catalog"
tags = ["catalog"]
examples = ["Find a record by key"]

[[agent]]
id = "expert"

[agent.a2a]
card_url = "https://expert.example/.well-known/agent-card.json"

# Audio, devices, processors and signal graphs
[[audio-input]]
id = "mic"
device = "default"
format = "S16"
sample_rate = "48kHz"
channels = 1

[[audio-output]]
id = "speaker"
device = "default"

[[signal-device]]
id = "radio"
backend = "soapy"
[signal-device.options]
driver = "rtlsdr"

[[signal-device]]
id = "recording"
backend = "sigmf"
[signal-device.options]
path = "./data/capture.sigmf-meta"
block_frames = 4096
# Set zero_code and full_scale together using the recording calibration.

[[signal-processor]]
id = "nfm"
path = "./plugins/libnfm.so"
[signal-processor.params]
freq = "445949200Hz"

[[channel]]
id = "iq"
capacity = 8
type = "signal"

[[channel]]
id = "audio"
capacity = 4
publish = true

[[channel]]
id = "carrier"
capacity = 4
publish = true

[[signal-graph]]
id = "receiver"
[signal-graph.ports]
"signal-device.radio.iq_out" = "iq"
"signal-processor.nfm.iq_in" = "iq"
"signal-processor.nfm.audio_out" = "audio"
"signal-processor.nfm.carrier_out" = "carrier"

# Metrics and export
[system.metrics]
enabled = true
listen = "127.0.0.1:9091"
path = "/metrics"
collect_timeout = "2s"
process = false
const_labels = { site = "lab" }

# To use registry.push(), set the Pushgateway URL.
# [system.metrics.push]
# url = "https://push.example/"
# username = "collector"
# password = "${PUSH_PASSWORD}"

[[metrics]]
id = "jobs"
prefix = "jobs"
const_labels = { service = "worker" }
export = true

[[channel]]
id = "results"
capacity = 16

[[channel.metrics]]
registry = "jobs"
collect = ["buffer", "traffic", "wait"]
```
