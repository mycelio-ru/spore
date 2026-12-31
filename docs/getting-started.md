# Run your first Spore project

Write a greeting in JavaScript, choose the recipient in TOML, and see how a single run finishes. You need [Spore](installation.md) on your `PATH`. This project uses no external services.

[Downloadable project files](../examples/projects/hello-world/)

## Create the project

Run these commands from a directory where you want to keep the project.

```sh
mkdir -p hello-world/src
cd hello-world
```

Save the following as `config.toml`.

```toml
[logging]
level = "info"

[runtime]
module_dir = "./src"

[[module]]
name = "hello"
entrypoint = "main.js"

[[instance]]
id = "greeters"
module = "hello"

[[instance.vars]]
recipient = "World"
```

The module `hello` points to `src/main.js`. The group `greeters` starts one instance by default. Its `recipient` variable belongs to the group, so another group could run the same code with a different value.

Save the following as `src/main.js`. The runtime provides `Instance` and `console` as globals.

```js
const recipient = Instance.getVar("recipient");
console.log(`Hello, ${recipient}!`);
```

## Run and verify

From the directory containing `config.toml`, run the server.

```sh
spore serve
```

Look for these messages in order. The logger also prints timestamps, targets, and instance IDs.

```text
Hello, World!
Instance completed
Runtime idle
```

Press **Ctrl+C** to stop the server. `Runtime idle` means there is no work in progress. To confirm that the code ran successfully, check the greeting and `Instance completed`.

## Change the input

Change `recipient` to `"Ada"` in `config.toml` and run `spore serve` again. You should see `Hello, Ada!`. If the greeting is missing, check that `level = "info"` and that the file is under `src/`.

Next, [send three jobs between two instances](guides/producer-consumer.md) or [learn how Spore resolves paths](config.md#paths).
