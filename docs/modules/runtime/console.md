# Console

`console.log` writes one entry at the `info` level to the server log. Use it to trace a run or verify the result of a small project.

## Configuration

Use `level = "info"` in [logging](../../config.md#logging). If you restrict [capabilities](../index.md#capabilities), include `console`.

## JS API

`console.log(...args: unknown[]): undefined` converts each argument to a string, joins the strings with a space, and returns `undefined`.

| Name | Type | Required | Default | Description |
|---|---|---|---|---|
| `args` | Any JS values | No | No arguments | Values to print in order |

Try the following in the [Hello World entry file](../../../examples/projects/hello-world/src/main.js).

```js
console.log("Processed", 3, "jobs");
```

Look for `Processed 3 jobs` after the timestamp and log target. Format structured data explicitly. For example, use `JSON.stringify` on a plain object containing only fields you want in the logs.

## Errors

A disabled `console` capability leaves the global unavailable. A failed string conversion propagates the JavaScript exception. A filter that hides `info` suppresses output even if the call succeeds.

## See also

[Runtime](index.md) · [Metrics](metric.md) · [Server lifecycle](../../cli.md#serve)
