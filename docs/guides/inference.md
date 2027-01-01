# Run a model on the CPU

[Example project](../../examples/projects/inference/)

Run a small ONNX graph and check its output by hand. The project includes the model, so the input stays local. You need Spore and the [ONNX Runtime CPU library](../modules/inference/onnx.md#runtime-library).

## Register the model

Open `examples/projects/inference/`. The graph in `asset/double.onnx` takes three numbers in one row and multiplies each by two. Its single output is named `doubled`.

```toml
[logging]
level = "info"

[runtime]
module_dir = "./src"

[[model]]
id = "double"
engine = "onnxruntime"
path = "./asset/double.onnx"
provider = "cpu"

[[module]]
name = "predict"
entrypoint = "main.js"

[[instance]]
id = "demo"
module = "predict"
```

The `path` starts in the configuration directory. The runtime opens the model before starting `demo`. The module uses the configuration ID `double` to find the session.

## Prepare a tensor

The entry file `src/main.js` supplies float32 values in the shape `[1, 3]` and reads the named output.

```js
const model = Model.get("double");
const input = Tensor.fromTypedArray(new Float32Array([1, 2, 3]), [1, 3]);
const { doubled } = await model.run(input);
console.log("Doubled", doubled.toTypedArray().join(", "));
```

The names serve different purposes. `double` identifies the configured model. `doubled` comes from the graph. Use `Object.keys(outputs)` on the object returned by `model.run` if you need to inspect output names.

## Verify the calculation

Run the following command from the project directory.

```sh
spore serve
```

Look for `Doubled 2, 4, 6` in the log. Press Ctrl+C after the instance finishes. Try replacing `[1, 2, 3]` with `[0.5, -2, 0]`. Run again and expect `Doubled 1, -4, 0`.

To see where shape validation happens, keep the three values and change only the shape to `[3]`. The [tensor](../modules/data/tensor.md) is valid, but the model expects two axes. The call rejects with `MODEL_RUN_FAILED`. Catch the error around `await model.run(input)` and log `error.code` to inspect it. Restore `[1, 3]` before continuing.

If no instance starts, check the [library and model path](../modules/inference/onnx.md#errors). For requests to a language model, see [Chat](../modules/inference/llm.md).
