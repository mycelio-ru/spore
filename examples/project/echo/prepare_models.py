"""Fetch pinned ONNX exports and adapt both models to Spore's single tensor input."""
from hashlib import file_digest
from pathlib import Path
import shutil
import tempfile
from urllib.request import urlopen
from zipfile import ZipFile

import onnx
from onnx import TensorProto, helper

MODELS = Path(__file__).resolve().parent / "models"


def fetch(path, url, digest):
    print(f"Downloading {path.name}", flush=True)
    with urlopen(url, timeout=120) as response, path.open("wb") as target:
        shutil.copyfileobj(response, target)
    with path.open("rb") as source:
        if file_digest(source, "sha256").hexdigest() != digest:
            raise ValueError(f"SHA256 mismatch for {path.name}")
    return path


def adapt_gigaam(source, frontend, target):
    # The v3 and v4 exports use the same 16 kHz log-mel frontend.
    with ZipFile(frontend) as wheel:
        mel = onnx.load_from_string(wheel.read("onnx_asr/preprocessors/data/gigaam_v4.onnx"))
    model = onnx.load(source)
    del mel.graph.input[1]
    mel.graph.node.insert(0, helper.make_node("Shape", ["waveforms"], ["waveforms_lens"], start=1))
    model.graph.CopyFrom(onnx.compose.merge_graphs(mel.graph, model.graph, [
        ("features", "features"), ("features_lens", "feature_lengths")
    ]))
    onnx.checker.check_model(model)
    onnx.save(model, target)


def adapt_mms(source, target):
    model = onnx.load(source)
    graph = model.graph
    # One unpadded phrase. Only the tokenizer IDs cross the JS boundary.
    del graph.input[:]
    graph.input.append(helper.make_tensor_value_info("tokens", TensorProto.UINT8, [1, "length"]))
    graph.node.insert(0, helper.make_node("Cast", ["tokens"], ["input_ids"], to=TensorProto.INT64))
    graph.node.insert(1, helper.make_node("Shape", ["tokens"], ["token_shape"]))
    graph.node.insert(2, helper.make_node("ConstantOfShape", ["token_shape"], ["attention_mask"],
                                         value=helper.make_tensor("one", TensorProto.INT64, [1], [1])))
    del graph.output[1:]  # Keep waveform, avoid copying the internal spectrogram.
    onnx.checker.check_model(model)
    onnx.save(model, target)


def prepare_asr(work):
    frontend = fetch(work / "onnx_asr.whl",
        "https://files.pythonhosted.org/packages/b4/80/"
        "ae4dee0244d9053631764e3ee52493432c54e181fd37d777951329f39c30/onnx_asr-0.13.0-py3-none-any.whl",
        "086b6b8caf6986e23d80a992dec4066e4427df315345a0bb0f342002861141cd")
    giga = fetch(work / "giga.onnx",
        "https://huggingface.co/istupakov/gigaam-v3-onnx/resolve/"
        "7f6d12bba540bd0b3bb1c198ad18d7e5b0f043c2/v3_ctc.int8.onnx",
        "ceb61454e2e1a2dec5872cbac1de0fe0a4271d1148f6b26b5bda53ff30a12acd")
    adapt_gigaam(giga, frontend, work / "asr.onnx")


def main():
    MODELS.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=MODELS) as tmp:
        work = Path(tmp)
        prepare_asr(work)
        mms = fetch(work / "mms.onnx",
            "https://huggingface.co/Xenova/mms-tts-rus/resolve/"
            "4eae20fc9e3442ec4ad1254d7f703a8cbbbab692/onnx/model_quantized.onnx",
            "6b5f850706ef7460501934c79f68f9af467776fff599bb07b6d9a6d3caa3f1f2")
        adapt_mms(mms, work / "tts.onnx")
        for name in ("asr.onnx", "tts.onnx"):
            (work / name).replace(MODELS / name)
    print("Ready", MODELS)


if __name__ == "__main__":
    main()
