"""Verify speech offline. Only --ptt SERIAL or --tx SERIAL enables the HackRF."""
import argparse
from array import array
import filecmp
import json
from pathlib import Path
import re
import shutil
import struct
import subprocess
import tempfile
import tomllib
import wave

PROJECT = Path(__file__).resolve().parent
RELEASE = PROJECT.parents[2] / "target/release"
PCM_HZ = 48_000
IQ_HZ = 12_000_000
FRAMES = 392_882
SAMPLES = FRAMES * (IQ_HZ // PCM_HZ)
LOOPBACK_PLUGINS = ("libpcm_file.so", "libnfm_tx.so", "libiq_recorder.so")


def prepare(work, loopback=False):
    with wave.open(str(PROJECT / "voice-ru.wav"), "rb") as wav:
        if (wav.getnchannels(), wav.getsampwidth(), wav.getframerate()) != (1, 2, PCM_HZ):
            raise ValueError("Expected mono PCM S16 at 48 kHz")
        pcm = wav.readframes(FRAMES)
        if wav.getnframes() != FRAMES or len(pcm) != 2 * FRAMES:
            raise ValueError("Unexpected length of voice-ru.wav")

    if loopback:
        samples = array("f", (s / 32768 for s, in struct.iter_unpack("<h", pcm)))
        (work / "input.f32").write_bytes(samples.tobytes())
        shutil.copyfile(PROJECT / "loopback.toml", work / "loopback.toml")
        for plugin in LOOPBACK_PLUGINS:
            (work / plugin).symlink_to(RELEASE / "examples" / plugin)

    shutil.copyfile(PROJECT / "config.toml", work / "config.toml")
    shutil.copyfile(PROJECT / "receiver.js", work / "receiver.js")
    (work / "libnfm.so").symlink_to(RELEASE / "libnfm.so")
    config = tomllib.loads((work / "config.toml").read_text())
    center = config["signal-processor"][0]["params"]["freq_hz"]
    metadata = {
        "global": {"core:version": "1.2.6", "core:datatype": "ci8", "core:sample_rate": IQ_HZ},
        "captures": [{"core:sample_start": 0, "core:frequency": center}],
        "annotations": [],
    }
    (work / "voice.sigmf-meta").write_text(json.dumps(metadata))
    subprocess.run(
        ["rustc", "--edition=2024", "-O", PROJECT / "modulate.rs", "-o", "modulate"],
        cwd=work, check=True,
    )
    subprocess.run([work / "modulate"], cwd=work, input=pcm, check=True, timeout=60)
    if ((work / "voice.sigmf-data").stat().st_size != 2 * SAMPLES or
            (work / "voice.f32").stat().st_size != 4 * FRAMES):
        raise ValueError("Incomplete modulation output")
    return center


def verify(work, config):
    result = subprocess.run(
        [RELEASE / "spore", "serve", "--config", config], cwd=work,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60,
    )
    print(result.stdout, end="", flush=True)
    result.check_returncode()
    if "NFM voice verified" not in result.stdout:
        raise RuntimeError("Missing confirmation from receiver.js")


def ptt(work, serial, center):
    # Leave queued speech time to drain before SoapyHackRF deactivates at EOF.
    padding = IQ_HZ * 300 // 1000
    with (work / "voice.sigmf-data").open("r+b") as iq:
        if iq.seek(0, 2) != 2 * SAMPLES:
            raise ValueError("Unexpected I/Q length before PTT")
        iq.truncate(2 * (SAMPLES + padding))
    template = (PROJECT / "ptt.toml").read_text()
    config = template.replace("@SERIAL@", serial).replace('"@TX_HZ@"', str(center))
    (work / "ptt.toml").write_text(config)
    shutil.copyfile(PROJECT / "ptt.js", work / "ptt.js")
    print(f"One Spore PTT cycle at {center} Hz, {SAMPLES + padding} I/Q pairs", flush=True)
    result = subprocess.run([
        "timeout", "-s", "INT", "-k", "2s", "13s",
        RELEASE / "spore", "serve", "--config", "ptt.toml",
    ], cwd=work, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    print(result.stdout, end="", flush=True)
    result.check_returncode()
    if "PTT verified" not in result.stdout:
        raise RuntimeError("Missing confirmation of TX completion and RX restart")


def check(work, args):
    loopback = args.loopback or args.ptt is not None
    center = prepare(work, loopback)
    if loopback:
        verify(work, "loopback.toml")
        recording = work / "loopback.sigmf-data"
        reference = work / "voice.sigmf-data"
        if not filecmp.cmp(recording, reference, shallow=False):
            raise RuntimeError("Streaming TX differs from the offline recording")
        print(f"NFM TX verified {SAMPLES} identical I/Q pairs. Replaying SigMF.", flush=True)
        recording.replace(reference)
    verify(work, "config.toml")
    if args.ptt is not None:
        return ptt(work, args.ptt, center)
    if args.tx is None:
        print("Offline check passed. TX disabled.")
        return

    print(f"One transmission at {center} Hz for {SAMPLES / IQ_HZ:.3f} s", flush=True)
    subprocess.run([
        "timeout", "-s", "INT", "-k", "2s", "13s",
        "hackrf_transfer", "-d", args.tx, "-t", "voice.sigmf-data",
        "-f", str(center), "-s", str(IQ_HZ), "-a", "0", "-p", "0", "-x", "0",
        "-n", str(SAMPLES),
    ], cwd=work, check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--tx", metavar="SERIAL", help="send once on an isolated test bench")
    mode.add_argument("--ptt", metavar="SERIAL", help="one RX/TX/RX cycle via Spore on an isolated bench")
    mode.add_argument("--loopback", action="store_true", help="check the streaming TX plugin offline")
    args = parser.parse_args()
    if args.ptt is not None and not re.fullmatch(r"[0-9a-fA-F]{32}", args.ptt):
        parser.error("Provide the full 32-digit hexadecimal serial number from hackrf_info")
    if args.tx is not None and not re.fullmatch(r"[0-9a-fA-F]+", args.tx):
        parser.error("Provide the hexadecimal serial number from hackrf_info")
    if not all((RELEASE / name).is_file() for name in ("spore", "libnfm.so")):
        parser.error("Build first with cargo build --locked --release -p spore -p nfm")
    if (args.loopback or args.ptt) and not all((RELEASE / "examples" / name).is_file() for name in LOOPBACK_PLUGINS):
        parser.error("Build plugins with cargo build --locked --release -p nfm --examples")
    with tempfile.TemporaryDirectory(prefix="spore-hackrf-tx-") as directory:
        check(Path(directory), args)
