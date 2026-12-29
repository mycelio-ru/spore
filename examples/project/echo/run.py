"""Simulate NFM echo, or explicitly enable live echo with --ptt SERIAL."""
import argparse
import cmath
import math
import os
from pathlib import Path
import re
import shutil
import signal
import struct
import subprocess
import tempfile
import time
import wave

PROJECT = Path(__file__).resolve().parent
ROOT = PROJECT.parents[2]
RELEASE = ROOT / "target/release"
SPORE = RELEASE / "spore"
PLUGINS = (RELEASE / "libnfm.so", RELEASE / "examples/libnfm_tx.so",
           RELEASE / "examples/libpcm_file.so")


def prepare(work, serial, speech, *, worker=None):
    for plugin in PLUGINS:
        (work / plugin.name).symlink_to(plugin)
    shutil.copyfile(PROJECT / "echo.js", work / "echo.js")
    config = (PROJECT / "config.toml").read_text()
    env = dict(os.environ, SPORE_SPEECH=str(speech).lower(), SPORE_SERIAL=serial or "0007",
               SPORE_DRIVER="hackrf" if serial else "spore_test")
    if speech:
        shutil.copyfile(worker or PROJECT / "speech.js", work / "speech.js")
        shutil.copytree(PROJECT / "lib", work / "lib")
        (work / "models").symlink_to(PROJECT / "models")
        config += "\n" + (PROJECT / "speech.toml").read_text()
    if not serial:
        config = config.replace('[signal-device.options]', '[signal-device.options]\nprofile="echo"\ntrace="echo"')
        if speech:
            config = config.replace('profile="echo"', 'profile="echo"\nvoice="voice.pcm"')
            config += "\n[[instance.vars]]\nverify = true\n"
            with wave.open(str(PROJECT.parent / "hackrf-tx/voice-ru.wav")) as wav:
                if (wav.getnchannels(), wav.getsampwidth(), wav.getframerate()) != (1, 2, 48000):
                    raise ValueError("Expected mono PCM S16 at 48 kHz")
                (work / "voice.pcm").write_bytes(wav.readframes(wav.getnframes()))
        if env["SPORE_DRIVER"] != "spore_test" or 'driver = "${SPORE_DRIVER}"' not in config or "hackrf" in config:
            raise RuntimeError("Expected only the simulated radio")
    (work / "config.toml").write_text(config)
    return env


def check_reply(path, duration, speech=False):
    # Recover the phase change over each 250-pair interval (one 48 kHz audio frame).
    hz = 12_000_000
    actual = path.stat().st_size / (2 * hz)
    if abs(actual - (duration + 1.0)) > 0.015:
        raise RuntimeError(f"Unexpected reply duration {actual:.3f} s")
    with path.open("rb") as iq:
        def verify(start, tone):
            iq.seek(round(start * hz) * 2)
            data = iq.read(2 * hz // 10)
            samples = [complex(*struct.unpack_from("bb", data, i)) for i in range(0, len(data), 500)]
            audio = [cmath.phase(a.conjugate() * b) for a, b in zip(samples, samples[1:])]
            if not audio or min(map(abs, samples)) < 60:
                raise RuntimeError(f"Missing carrier at {start} s")
            rms = math.sqrt(sum(x * x for x in audio) / len(audio))
            if tone is None:
                return rms
            if not tone:
                if rms > 0.02:
                    raise RuntimeError("Missing pause within the transmission")
                return
            crossings = sum(a <= 0 < b for a, b in zip(audio, audio[1:]))
            if rms < 0.03 or abs(crossings * 10 - tone) > 30:
                raise RuntimeError(f"Expected {tone} Hz at {start} s, got {crossings * 10} Hz")

        verify(0.15, 1200)
        if speech:
            if max(verify(0.4 + duration * i / 5, None) for i in range(1, 5)) < 0.003:
                raise RuntimeError("Missing synthesized audio")
        else:
            verify(0.45, 900)
            if duration < 1:
                verify(0.8, 0)
            verify(0.4 + duration - 0.15, 900)
        verify(0.55 + duration, 600)


def stop(app):
    app.send_signal(signal.SIGINT)
    try:
        return app.wait(timeout=5)
    finally:
        if app.poll() is None:
            app.kill()


def capture(work, env, cycles, completed=None):
    driver = ROOT / "crates/server/tests/fixtures/soapy/receiver.cc"
    subprocess.run(["c++", "-std=c++17", "-shared", "-fPIC", driver, "-lSoapySDR",
                    "-o", work / "libechoTest.so"], check=True)
    trace = work / "echo"
    env = dict(env, SOAPY_SDR_PLUGIN_PATH=str(work))
    log = work / "spore.log"
    with log.open("w") as output, subprocess.Popen(
            [SPORE, "serve", "--config", "config.toml"], cwd=work, env=env,
            stdout=output, stderr=subprocess.STDOUT) as app:
        try:
            deadline = time.monotonic() + 40
            while (not trace.exists() or trace.read_text().count("start rx") < cycles + 1
                   or (completed and not completed(log.read_text()))):
                if app.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError("Expected replies and return to RX")
                time.sleep(0.02)
            if stop(app):
                raise RuntimeError("Echo did not stop cleanly")
        finally:
            if app.poll() is None:
                app.kill()
            print(log.read_text(), end="")
    return trace, log


def simulate(work, env, speech):
    cycles = 1 if speech else 2
    trace, log = capture(work, env, cycles)
    cycle = "setup rx\nstart rx\ncarrier off\nstop rx\nclose rx\nsetup tx\nstart tx\nstop tx\nclose tx\n"
    if speech:
        cycle = cycle.replace("carrier off\n", "carrier off\n" * 2)
    if trace.read_text() != cycle * cycles + "setup rx\nstart rx\nstop rx\nclose rx\n":
        raise RuntimeError(f"Unexpected radio transitions\n{trace.read_text()}")
    if speech:
        result = log.read_text()
        lengths = re.findall(r"Speech ASR ms \d+ TTS ms \d+ frames (\d+)", result)
        if len(lengths) != 2 or "атмосферное оптическое" not in result or "источником света" not in result:
            raise RuntimeError("Expected Russian transcription and synthesized speech")
        duration = int(lengths[-1]) / 48000
        if not 8.5 < duration <= 15:
            raise RuntimeError("Expected the full synthesized phrase instead of the 8.185 s recording")
        check_reply(work / "echo1.cs8", duration, speech=True)
        print("Speech echo verified: stale reply discarded, ASR, TTS, tones, simulated TX and RX restart")
        return
    check_reply(work / "echo1.cs8", 0.9)
    check_reply(work / "echo2.cs8", 10)
    print("Echo verified: two replies, pause, 10 s limit, high/low tones, RX restart and shutdown")


def live(work, env):
    print("Live automatic transmission enabled. Press Ctrl+C to stop.", flush=True)
    signal.signal(signal.SIGTERM, signal.default_int_handler)
    with subprocess.Popen([SPORE, "serve", "--config", "config.toml"], cwd=work,
                          env=env, start_new_session=True) as app:
        try:
            return app.wait()
        except KeyboardInterrupt:
            return stop(app)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--ptt", metavar="SERIAL", help="enable repeated transmissions on an isolated bench")
    parser.add_argument("--speech", action="store_true", help="repeat recognized Russian text using MMS")
    args = parser.parse_args()
    if args.ptt is not None and not re.fullmatch(r"[0-9a-fA-F]{32}", args.ptt):
        parser.error("Provide the full 32-digit hexadecimal serial number from hackrf_info")
    if not all(path.is_file() for path in (SPORE, *PLUGINS)):
        parser.error("Build spore, nfm and its examples in release mode first")
    if args.speech and not all((PROJECT / "models" / name).is_file() for name in ("asr.onnx", "tts.onnx")):
        parser.error("Run prepare_models.py first")
    with tempfile.TemporaryDirectory(prefix="spore-echo-") as directory:
        work = Path(directory)
        env = prepare(work, args.ptt, args.speech)
        if not args.ptt:
            return simulate(work, env, args.speech)
        return live(work, env)


if __name__ == "__main__":
    raise SystemExit(main())
