# Deployment

Use the [HTTP service](../guides/http-service.md) to verify a deployment with a known request. These Linux examples assume an [installed binary](../installation.md) at `$HOME/.local/bin/spore` and an unused local port 8080.

## Check the foreground process

From a repository checkout, copy the example to a new directory at `$HOME/spore-echo`. Keep `config.toml` and `src/` together. Check the version and start it.

```sh
cd "$HOME/spore-echo"
"$HOME/.local/bin/spore" --version
"$HOME/.local/bin/spore" serve --config config.toml
```

In a second terminal, check the response.

```sh
curl -i -H 'Content-Type: application/json' -d '{"ready":true}' http://127.0.0.1:8080/echo/test
```

Expect HTTP 200 and `{"label":"test","value":{"ready":true}}`. Stop with Ctrl+C and wait for exit before starting another copy. Use the same probe after each deployment.

## Run a systemd user service

Save this unit as `~/.config/systemd/user/spore-echo.service`. It runs under your user manager. The example uses the [systemd stop signal](https://www.freedesktop.org/software/systemd/man/latest/systemd.kill.html) that Spore handles for orderly shutdown.

```ini
[Unit]
Description=Spore echo service

[Service]
WorkingDirectory=%h/spore-echo
ExecStart=%h/.local/bin/spore serve --config config.toml
KillSignal=SIGINT
Restart=on-failure
RestartSec=5s

[Install]
WantedBy=default.target
```

```sh
systemctl --user daemon-reload
systemctl --user start spore-echo.service
systemctl --user status spore-echo.service
journalctl --user -u spore-echo.service -n 50
```

Repeat the HTTP probe. Use `systemctl --user enable spore-echo.service` to start it with your user manager. Session lifetime depends on the host. Stop this copy with `systemctl --user stop spore-echo.service` before trying Docker. Process restarts and [instance retries](../modules/runtime/instance.md#scheduling-and-restarts) have separate budgets.

## Run in Docker

Use a Linux binary matching the container architecture and a compatible glibc. These instructions use a local Docker daemon. In a separate copy of the HTTP example, change `listen` to `"0.0.0.0:8080"` so the container can receive forwarded traffic. Run the following command from that copy. The [Docker run options](https://docs.docker.com/reference/cli/docker/container/run/) publish the port on host loopback, mount the executable and application read-only, and select `SIGINT` for stopping.

```sh
docker run --rm --name spore-echo \
    --user "$(id -u):$(id -g)" \
    --stop-signal SIGINT \
    --publish 127.0.0.1:8080:8080 \
    --mount "type=bind,src=$HOME/.local/bin/spore,dst=/usr/local/bin/spore,readonly" \
    --mount "type=bind,src=$PWD,dst=/app,readonly" \
    ubuntu:24.04 /usr/local/bin/spore serve --config /app/config.toml
```

Run the probe from the host, then use `docker stop spore-echo` in a second terminal. The echo service needs no writable project files. Give other projects separate writable mounts for output, recovery and artifact data. Configure native libraries inside the container for workloads that need them.

## Supply settings and stop safely

Use [environment references](../config.md#environment-variables-and-units) for deployment settings. Supply required variables to the managed process, even if they already exist in your interactive shell. Keep credentials out of the project directory and image. Use your deployment's secret store and restrict access to the resulting process environment.

Before stopping a busy service, withdraw traffic and let in-flight work finish where possible. Send `SIGINT` and allow time for shutdown. Verify termination in the [logs](logging.md). An interrupted external operation can have an unknown result. Check [task recovery](../modules/agents/task.md#recovery) before repeating it.

For an upgrade, retain the previous binary and matching project files. Record the current version and back up persistent state. Repeat the same probe after restart. Before reverting a binary, check compatibility with any data written by the new version.
