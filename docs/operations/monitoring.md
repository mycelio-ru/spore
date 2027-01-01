# Monitoring

Check process availability and application progress separately. For a request handler, probe a known route. For a consumer, count completed jobs and compare that count with accepted work.

## Expose a registry

Use the complete [worker metrics example](../modules/runtime/metric.md#configuration). Append this table to its configuration and keep the server running after the worker finishes.

```toml
[system.metrics]
enabled = true
listen = "127.0.0.1:9091"
path = "/metrics"
```

From a second terminal, query both registries.

```sh
curl -fsS http://127.0.0.1:9091/metrics
curl -fsS 'http://127.0.0.1:9091/metrics?registry=jobs'
```

The first request reads the system registry. The second selects the exported `jobs` registry. Look for `worker_done_total{site="lab"} 1`. The count survives the end of the instance while this process runs. Stop with Ctrl+C.

Keep this listener private. An unknown registry or `export = false` yields 404. An empty or repeated `registry` parameter yields 400. If a JS collector fails, check `spore_scrape_collector_errors` even on a successful scrape. The example registry prefixes this name with `worker_`. See [collector behavior](../modules/runtime/metric.md#collectors-and-export).

## Pick useful measurements

| Symptom | Compare | What to try |
|---|---|---|
| Backlog grows | Channel traffic, buffer occupancy and pending operations | Measure consumer work and send wait time before increasing capacity. |
| Workers keep restarting | Instance lifecycle, restart counts and errors per run | Find the first failing attempt in the [logs](logging.md). |
| Agent responses slow down | `agent.stats.queued`, `running`, `waiting` and model `usage` event duration | Check pending decisions and provider latency before raising concurrency. |
| Requests succeed but results are stale | Completion counts and a known output from the latest input | Run an end-to-end probe through the same route. |

Opt into [resource metrics](../modules/runtime/metric.md#resource-metrics) on the resources you need. Use bounded labels such as the operation or group. Put individual task IDs in logs to avoid creating a new time series per task.

For a short run that may finish between scrapes, consider an explicit [push](../config.md#system-metrics) before exit. Verify destination configuration and observe the promise outcome. The HTTP listener and push settings are independent.
