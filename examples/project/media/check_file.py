"""Run the finite two-instance example in a fresh directory, then decode its output."""
import argparse
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

sys.path.append(str(Path(__file__).resolve().parents[1]))
from serve_check import serve_check


EXAMPLE = Path(__file__).resolve().parent
WIDTH, HEIGHT, COUNT = 64, 48, 24
FRAME_BYTES = WIDTH * HEIGHT * 3


def ffmpeg(directory, *args, data=None):
    return subprocess.run(
        ["ffmpeg", "-nostdin", "-v", "error", *args], cwd=directory,
        input=data, stdout=subprocess.PIPE, check=True, timeout=30,
    ).stdout


def decode(directory, filename):
    return ffmpeg(directory, "-i", filename, "-map", "0:v:0", "-fps_mode", "passthrough",
                  "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1")


def check(binary, directory, typed):
    shutil.copytree(EXAMPLE / "src", directory / "src")
    config = (EXAMPLE / "file.toml").read_text()
    if typed:
        config = config.replace('[[channel]]', '[[channel]]\ntype = "image"', 1)
    (directory / "file.toml").write_text(config)
    # Distinct two-tone frames make a lost, duplicated or reordered frame detectable.
    frames = bytearray()
    for i in range(COUNT):
        left = bytes((20 + i * 8, 200 - i * 6, 40))
        right = bytes((36, 20 + i * 8, 200 - i * 6))
        frames.extend((left * (WIDTH // 2) + right * (WIDTH // 2)) * HEIGHT)
    ffmpeg(directory, "-f", "rawvideo", "-pixel_format", "rgb24", "-video_size",
           f"{WIDTH}x{HEIGHT}", "-framerate", "25", "-i", "pipe:0",
           "-c:v", "ffv1", "input.mkv", data=frames)
    print(serve_check(binary, directory, "file.toml", 2, 30), end="")
    reference = decode(directory, "input.mkv")
    output = decode(directory, "output.mkv")
    if len(output) != len(reference) or len(output) != FRAME_BYTES * COUNT:
        raise ValueError("unexpected frame count or dimensions")
    dimensions = subprocess.check_output(
        ["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height",
         "-of", "csv=p=0", "output.mkv"], cwd=directory, text=True).strip()
    if dimensions != f"{WIDTH},{HEIGHT}":
        raise ValueError(f"unexpected output dimensions: {dimensions}")
    for i in range(COUNT):
        start = i * FRAME_BYTES
        expected = reference[start:start + FRAME_BYTES]
        actual = output[start:start + FRAME_BYTES]
        for channel in range(3):
            errors = [abs(a - b) for a, b in zip(actual[channel::3], expected[channel::3])]
            if sum(errors) / len(errors) > 3 or max(errors) > 12:
                raise ValueError(f"frame {i}, RGB channel {channel} differs from reference")
    kind = "image" if typed else "message"
    print(f"{kind} verified {COUNT} ordered {WIDTH}x{HEIGHT} frames, including the final frame.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("spore", type=Path)
    args = parser.parse_args()
    for typed in (False, True):
        with tempfile.TemporaryDirectory() as work:
            check(args.spore.resolve(), Path(work), typed)
