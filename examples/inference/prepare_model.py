"""Generate and check the Spore inference example and CPU test fixtures."""

from pathlib import Path

import numpy as np
import onnx
from onnx import TensorProto, helper
from onnx.reference import ReferenceEvaluator


def double_graph():
    return helper.make_graph(
        [helper.make_node("Mul", ["values", "two"], ["doubled"], name="double_values")],
        "double",
        [helper.make_tensor_value_info("values", TensorProto.FLOAT, [1, 3])],
        [helper.make_tensor_value_info("doubled", TensorProto.FLOAT, [1, 3])],
        initializer=[helper.make_tensor("two", TensorProto.FLOAT, [], [2.0])],
    )


def dynamic_graph():
    shape = ["batch", 3]
    return helper.make_graph(
        [
            helper.make_node("Identity", ["pixels"], ["bytes"]),
            helper.make_node("Cast", ["pixels"], ["floats"], to=TensorProto.FLOAT),
        ],
        "dynamic_outputs",
        [helper.make_tensor_value_info("pixels", TensorProto.UINT8, shape)],
        [
            helper.make_tensor_value_info("bytes", TensorProto.UINT8, shape),
            helper.make_tensor_value_info("floats", TensorProto.FLOAT, shape),
        ],
    )


def pairs_graph():
    # An odd number of inputs passes signature validation but fails inside Reshape.
    return helper.make_graph(
        [helper.make_node("Reshape", ["values", "shape"], ["pairs"], name="make_pairs")],
        "pairs",
        [helper.make_tensor_value_info("values", TensorProto.FLOAT, ["count"])],
        [helper.make_tensor_value_info("pairs", TensorProto.FLOAT, ["rows", 2])],
        initializer=[helper.make_tensor("shape", TensorProto.INT64, [2], [-1, 2])],
    )


def save_checked(graph, filename, feeds, expected):
    model = helper.make_model(
        graph, producer_name="spore", opset_imports=[helper.make_opsetid("", 13)], ir_version=8
    )
    onnx.checker.check_model(model)
    outputs = ReferenceEvaluator(model).run(list(expected), feeds)
    for result, reference in zip(outputs, expected.values(), strict=True):
        np.testing.assert_array_equal(result, reference, strict=True)
    path = Path(__file__).resolve().parent / "model" / filename
    path.parent.mkdir(exist_ok=True)
    onnx.save(model, path)
    print(f"Checked {path}")
    return model, path


def main():
    values = np.array([[1, 2, 3]], dtype=np.float32)
    model, path = save_checked(double_graph(), "double.onnx", {"values": values}, {"doubled": values * 2})
    model.metadata_props.add(key="ort_config", value='{"session_options":{"enable_profiling":1}}')
    onnx.checker.check_model(model)
    onnx.save(model, path.with_name("double-profile.onnx"))
    pixels = np.arange(6, dtype=np.uint8).reshape(2, 3)
    save_checked(
        dynamic_graph(), "dynamic.onnx", {"pixels": pixels},
        {"bytes": pixels, "floats": pixels.astype(np.float32)},
    )

    even = np.arange(4, dtype=np.float32)
    save_checked(pairs_graph(), "pairs.onnx", {"values": even}, {"pairs": even.reshape(2, 2)})


if __name__ == "__main__":
    main()
