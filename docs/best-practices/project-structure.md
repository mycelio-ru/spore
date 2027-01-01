# Organize a project

## Problem

A worker runs from a checkout but fails from a service directory. Its imports, schema and output path may each have a different base directory.

## Recommendation

Keep the configuration at the project root. Put entry points and imported helpers in `src/`, immutable inputs in `asset/` and writable results in a separate volume. Register a module when Spore must start it or resolve one of its exports. Import ordinary helpers from the code that uses them.

## Rationale

Spore resolves [project paths](../config.md#paths) from the TOML directory. An entry point starts at `module_dir`. Imports resolve relative to the importing file and must stay inside the module directory. Splitting input and output lets you grant different access to each.

## Example

Run a copy of the [file processing project](../guides/file-processing.md) from its parent directory.

```sh
spore serve --config file-processing/config.toml
```

Look for `Ready jobs 2`, stop Spore and inspect `file-processing/output/ready.json`. It should contain `[1,3]`. Replace the input only in the copy and repeat to check which path resolves.

## Trade-offs

A separate entry point needs a declaration, its own execution context and an explicit way to exchange state. For a pure transformation, a [relative import](../engine.md#load-code) keeps the call local. Use a separate instance when the work needs its own lifecycle, permissions or queue.
