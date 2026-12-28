"""Adapt the pinned tiny-voca-ru export to Spore's single-tensor Model.run()."""
from pathlib import Path
import sys
import tempfile

import onnx
from onnx import TensorProto as T, helper

PROJECT = Path(__file__).resolve().parent
sys.path.insert(0, str(PROJECT.parent))
sys.dont_write_bytecode = True
from echo.prepare_models import MODELS, fetch, prepare_asr

URL = ("https://huggingface.co/egnch/tiny-voca-ru/resolve/"
       "406538817cc365e55b6571c12b81ca74e4cb878c/onnx/model.onnx")
SHA256 = "52427c7cba5cd0ae92634d93fd52ed7fb42935617bb3393f0d89a9d069210f42"


def adapt(source, target):
    model = onnx.load(source)
    graph = model.graph
    # uint8[1, 1 + 2*N] = voice, token_0, stress_0, ... token_N-1, stress_N-1.
    del graph.input[:]
    graph.input.append(helper.make_tensor_value_info("phrase", T.UINT8, [1, "size"]))
    del graph.output[1:]  # Only audio is needed, durations are int64.
    for name, value in [("speed", 1.0), ("pitch_shift", 0.0), ("pitch_range", 1.0)]:
        graph.initializer.append(helper.make_tensor(name, T.FLOAT, [1], [value]))
    for name, value in [("index0", 0), ("index1", 1), ("index2", 2), ("end_index", 2**31 - 1)]:
        graph.initializer.append(helper.make_tensor(name, T.INT64, [1], [value]))
    nodes = [
        helper.make_node("Cast", ["phrase"], ["phrase_i64"], to=T.INT64),
        helper.make_node("Gather", ["phrase_i64", "index0"], ["voice_2d"], axis=1),
        helper.make_node("Squeeze", ["voice_2d", "index0"], ["voice"]),
        helper.make_node("Slice", ["phrase_i64", "index1", "end_index", "index1", "index2"], ["tokens"]),
        helper.make_node("Slice", ["phrase_i64", "index2", "end_index", "index1", "index2"], ["stress"]),
    ]
    for node in reversed(nodes):
        graph.node.insert(0, node)
    onnx.checker.check_model(model)
    onnx.save(model, target)


if __name__ == "__main__":
    MODELS.mkdir(exist_ok=True)
    target = MODELS / "tiny-voca-ru.onnx"
    with tempfile.TemporaryDirectory(dir=MODELS) as tmp:
        work = Path(tmp)
        adapt(fetch(work / "model.onnx", URL, SHA256), work / target.name)
        if not (MODELS / "asr.onnx").is_file():
            prepare_asr(work)
            (work / "asr.onnx").replace(MODELS / "asr.onnx")
        (work / target.name).replace(target)
    print("Ready", target)
