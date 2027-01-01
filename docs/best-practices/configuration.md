# Reuse configuration across environments

## Problem

Two nearly identical configurations drift apart. A deployment that changes one endpoint also changes a queue limit or enables a tool by accident.

## Recommendation

Keep stable resource IDs, permissions and limits together. Substitute deployment-specific strings at the point of use. Check required values before the first operation with side effects.

## Rationale

Spore [expands environment variables](../config.md#environment-variables-and-units) once after parsing TOML. An unset variable prevents loading. An empty variable can still be valid for a string. Values in `instance.vars` stay strings even when they look numeric.

## Example

In [Hello World](../getting-started.md), replace the existing variable table and run from the project directory.

```toml
[[instance.vars]]
recipient = "${GREETING_NAME}"
```

```sh
GREETING_NAME=Taylor spore serve
```

Expect `Hello, Taylor!`. Stop the server, unset `GREETING_NAME` and start it again. Configuration loading should fail before the instance starts. This gives you a quick check that the process received the intended settings.

## Trade-offs

Environment substitution works well for a small number of values. Separate configurations can be easier to review when environments require different graphs or grants. Exercise each configuration with the same [output checks](testing.md). Avoid putting credentials in group variables or logs.
