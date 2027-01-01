# Operations

Start by checking the application in the foreground. Keep the same configuration, entry points and test input when you move it under a service manager. This makes it easier to isolate a change in environment, permissions or networking.

| Question | Start here |
|---|---|
| How do I run Spore unattended and stop it cleanly? | [Deployment](deployment.md) |
| How do I prepare, publish and verify a Spore release? | [Releases](releases.md) |
| Which run failed and will it retry? | [Logging](logging.md) |
| Is the service still doing useful work? | [Monitoring](monitoring.md) |
| Why does a running process return no results? | [Troubleshooting](troubleshooting.md) |

Use the [HTTP project](../guides/http-service.md) for a request and response check. For a finite job, verify output from the current run. A running process can have no active instances. See [server behavior](../cli.md#serve).
