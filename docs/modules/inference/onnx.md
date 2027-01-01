# ONNX

Spore opens a local ONNX graph once per configured ID and shares the session across instances. Start with the [CPU guide](../../guides/inference.md) to check a known graph and input.

## Configuration

```toml
[[model]]
id = "double"
engine = "onnxruntime"
path = "./asset/double.onnx"
provider = "cpu"
```

In addition to the required [model fields](model.md#configuration), configure the following settings.

| Name | Type | Required | Default | Description |
|---|---|---|---|---|
| `path` | string | Yes | — | Model file relative to the configuration directory or an absolute path |
| `provider` | string | No | `"cpu"` | `"cpu"` or `"cuda"` |
| `device_id` | integer | CUDA only, optional | `0` | Nonnegative index among devices visible to the process. Omit for CPU. |

Use `[[model.metrics]]` for [inference and queue metrics](../runtime/metric.md#resource-metrics). Graphs must have one input and at least one named output. Each port must carry a `float32` or `uint8` tensor.

### Runtime library

This project tests Linux x86-64 CPU inference with ONNX Runtime 1.23.2. If the loader cannot locate the library, point `ORT_DYLIB_PATH` at the actual shared library before starting Spore. For example, adjust the path below to your installation.

```sh
export ORT_DYLIB_PATH=/opt/onnxruntime/lib/libonnxruntime.so.1.23.2
spore serve
```

For CUDA use a GPU-enabled library and set `provider = "cuda"`. Failure to register the provider or open the selected device stops startup. A successful CUDA session may still use CPU kernels for some operators.

## JS API

`await model.run(input)` takes one [Tensor](../data/tensor.md) and returns an object with a null prototype. Each own property maps an output name to a tensor. Fixed dimensions must match the graph exactly. Dynamic dimensions take their values from the supplied input.

Use this variation in the [example project](../../../examples/projects/inference/) to select one column from a matrix. It prints `6,-4,1`.

```js
const matrix = Tensor.fromTypedArray(new Float32Array([0, 3, 0, -2, 0, 0.5]), [3, 2]);
const input = matrix.slice([[0, 3], [1, 2]]).transpose([1, 0]);
const outputs = await Model.get("double").run(input);
console.log(outputs.doubled.toTypedArray().join(","));
```

### Concurrency and ownership

Calls on one session run one at a time. CPU execution borrows a contiguous input, including a contiguous slice with an offset. Spore packs a noncontiguous view into logical order once. Outputs have their own storage and survive the next call. `toTypedArray()` makes a further copy for JS.

Spore tensors reside in host memory even for CUDA. The runtime handles device transfers. The promise resolves once every named output is available on the CPU.

## Errors

If the system library prints repeated `Schema error: Trying to register schema` messages, try setting `ORT_DYLIB_PATH` to a standalone CPU library. On Linux x86-64, a standalone 1.23.2 build ran the example without these messages.

Startup checks all declared ONNX models before launching any instance, even for groups with `min = 0`. If startup fails, check the model ID, path, library, graph signature and CUDA device index in the diagnostic.

| Exception | Cause and recovery |
|---|---|
| `TypeError` | Pass a `Tensor` to `run` and check the selected engine. |
| `ModelRunError` (`MODEL_RUN_FAILED`) | Compare element type, rank and axis lengths with the graph. An operator can also fail at runtime. Correct the input before trying again. |
| `ModelWorkerError` (`MODEL_WORKER_FAILED`) | The execution worker failed. Inspect the runtime log for the model ID. |

## See also

[Inference](index.md) · [Model permissions](model.md#js-api) · [Tensor views](../data/tensor.md#shape-and-ownership)
