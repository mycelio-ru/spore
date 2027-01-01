# Spore command line

Use `spore serve` to run a project and `spore completions` to generate a shell script. Run `spore --help` for the list of commands or `spore help serve` for one command.

```text
spore [OPTIONS] <COMMAND>
```

| Option | Effect |
|---|---|
| `-c`, `--config <FILE>` | Select a TOML file. Defaults to `config.toml` in the current directory. |
| `-h`, `--help` | Print help and exit. |
| `-V`, `--version` | Print the binary version and exit. |

## Serve

Run any one of these commands from the repository root. The global configuration option can go before or after `serve`.

```sh
spore serve --config examples/projects/hello-world/config.toml
spore -c examples/projects/hello-world/config.toml serve
```

The server reads the [configuration](config.md), prepares resources and listeners, and starts the scheduled instances. It stays alive after the last instance exits. Press Ctrl+C or send `SIGINT` and wait for the process to exit before reusing its ports.

| Observation | What to check |
|---|---|
| Startup fails | Check the first error for a configuration, resource, or listener failure. |
| A run fails repeatedly | Find its group and run ID in the log. Check the [restart policy](modules/runtime/instance.md#scheduling-and-restarts). |
| `Runtime idle` appears | Check each run for completion or failure. A group can exhaust its retries and become idle. |

A zero exit status confirms an orderly server shutdown. To test a finite workload, also check its output. Invalid startup configuration, loss of a worker thread, or a fatal listener failure can cause a nonzero exit.

## Completions

```text
spore completions <SHELL>
```

Choose `bash`, `elvish`, `fish`, `powershell`, or `zsh`. The command writes the completion script to standard output without opening the project file. For example, load completions in your current Bash session.

```bash
source <(spore completions bash)
```
