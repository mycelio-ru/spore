"""Run from the extracted Spore CUDA bundle's example directory on the NVIDIA host."""

import ctypes
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile

sys.path.append(str(Path(__file__).resolve().parents[1]))
from serve_check import serve_check



def record(report, filename, args, env):
    result = subprocess.run(args, cwd=report, env=env, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True, errors="replace", timeout=90)
    (report / filename).write_text(result.stdout)
    return result.returncode, result.stdout


def record_host(report, lib, env):
    host = [platform.node(), platform.platform(), Path("/etc/os-release").read_text(),
            f"ORT: {(lib.parent / 'VERSION_NUMBER').read_text().strip()}",
            f"CUDA_VISIBLE_DEVICES={env.get('CUDA_VISIBLE_DEVICES', '<unset>')}",
            f"CUDA_DEVICE_ORDER={env.get('CUDA_DEVICE_ORDER', '<unset>')}"]
    _, deps = record(report, "provider-ldd.txt", ["ldd", lib / "libonnxruntime_providers_cuda.so"], env)
    paths = dict(re.findall(r"(lib(?:cudart|cudnn)\.so\.[\d.]+) => (/\S+)", deps))
    host.extend(str(Path(path).resolve()) for path in paths.values())
    (report / "host.txt").write_text("\n".join(host) + "\n")
    status, _ = record(report, "gpu.csv", ["nvidia-smi", "--query-gpu=index,name,uuid,driver_version",
                                         "--format=csv"], env)
    if status:
        raise ValueError("nvidia-smi failed (see gpu.csv)")
    runtime = ctypes.CDLL(paths.get("libcudart.so.12", "libcudart.so.12"))
    cudnn = ctypes.CDLL(paths.get("libcudnn.so.9", "libcudnn.so.9"))
    version = ctypes.c_int()
    runtime.cudaRuntimeGetVersion.argtypes = [ctypes.POINTER(ctypes.c_int)]
    if runtime.cudaRuntimeGetVersion(ctypes.byref(version)) != 0:
        raise ValueError("cudaRuntimeGetVersion failed")
    cuda_version = f"{version.value // 1000}.{version.value % 1000 // 10}"
    cudnn.cudnnGetProperty.argtypes = [ctypes.c_int, ctypes.POINTER(ctypes.c_int)]
    parts = []
    for prop in (0, 1, 2):  # MAJOR_VERSION, MINOR_VERSION, PATCH_LEVEL
        if cudnn.cudnnGetProperty(prop, ctypes.byref(version)) != 0:
            raise ValueError("cudnnGetProperty failed")
        parts.append(str(version.value))
    with (report / "host.txt").open("a") as out:
        print(f"CUDA Runtime {cuda_version}\ncuDNN {'.'.join(parts)}", file=out)
        count = ctypes.c_int()
        runtime.cudaGetDeviceCount.argtypes = [ctypes.POINTER(ctypes.c_int)]
        status = runtime.cudaGetDeviceCount(ctypes.byref(count))
        if status:
            raise ValueError(f"cudaGetDeviceCount failed with status {status}")
        print(f"Visible CUDA devices: {count.value}", file=out)
    return count.value


def check_profile(report):
    profiles = list(report.glob("onnxruntime_profile*.json"))
    if len(profiles) != 1:
        raise ValueError(f"Expected one ORT profile, found {len(profiles)}")
    events = [event for event in json.loads(profiles[0].read_text())
              if event.get("cat") == "Node" and event.get("name") == "double_values_kernel_time"
              and event.get("args", {}).get("op_name") == "Mul"]
    providers = [event["args"].get("provider") for event in events]
    if providers != ["CUDAExecutionProvider"] * 2:
        raise ValueError(f"Expected two Mul calls on CUDA, got {providers}")
    print("double_values (Mul): CUDAExecutionProvider for both inputs")


def verify(example, report):
    lib = example.parent / "onnxruntime/lib"
    spore = example.parent / "spore"
    env = dict(os.environ, ORT_DYLIB_PATH=str(lib / "libonnxruntime.so.1"))
    env.pop("ORT_LOAD_CONFIG_FROM_MODEL", None)
    # Ordinals start at zero. The first missing ordinal must also fit ORT's DeviceId.
    missing_id = record_host(report, lib, env)
    if not 1 <= missing_id <= 32767:
        raise ValueError(f"Cannot test a missing CUDA device with {missing_id} visible devices")

    (report / "model").mkdir()
    (report / "src").mkdir()
    shutil.copy(example / "src/check.js", report / "src")
    shutil.copy(example / "model/double.onnx", report / "model")
    shutil.copy(Path(__file__).resolve().parent / "model/double-profile.onnx", report / "model")
    config = (example / "cuda.toml").read_text()
    (report / "cuda.toml").write_text(config)
    bad = config.replace("device_id = 0", f"device_id = {missing_id}").replace("min = 1", "min = 0")
    (report / "invalid.toml").write_text(bad)
    status, log = record(report, "invalid.log", [spore, "serve", "--config", "invalid.toml"], env)
    (report / "invalid.exit").write_text(f"{status}\n")
    invalid_ok = (status > 0 and "double_gpu" in log and f"CUDA (device_id={missing_id})" in log
                  and "Starting instance" not in log
                  and re.search(r"invalid device (id|ordinal)|cudaErrorInvalidDevice", log, re.I))
    print(f"device_id={missing_id}: exit {status} (see invalid.log)")

    # Keep the CPU session on the original model so only the GPU session writes a trace.
    prefix, gpu = config.split('id = "double_gpu"')
    profiled = gpu.replace("./model/double.onnx", "./model/double-profile.onnx", 1)
    (report / "profile.toml").write_text(prefix + 'id = "double_gpu"' + profiled)
    log = serve_check(spore, report, "profile.toml", 2, 90,
                      env=dict(env, ORT_LOAD_CONFIG_FROM_MODEL="1"), log=report / "inference.log")
    expected = [f"{model}/{result}" for model in ("double_cpu", "double_gpu")
                for result in ("dense: 2, 4, 6", "column: 6, -4, 1")]
    if not all(line in log for line in expected):
        raise ValueError("CPU/CUDA output check failed (see inference.log)")
    check_profile(report)
    if not invalid_ok:
        raise ValueError("Missing device diagnostic needs review (see invalid.log)")


if __name__ == "__main__":
    report = Path(tempfile.mkdtemp(prefix="spore-cuda-report-"))
    try:
        verify(Path.cwd(), report)
    except (OSError, ValueError, subprocess.TimeoutExpired) as error:
        raise SystemExit(str(error))
    finally:
        print("Report:", shutil.make_archive(str(report), "gztar", root_dir=report))
