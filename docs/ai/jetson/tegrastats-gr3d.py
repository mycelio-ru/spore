#!/usr/bin/python3
"""Supply the missing GR3D percentage on Orin NX for jetson-exporter 0.3.1."""

import re
import subprocess
import sys
from pathlib import Path

LOAD = Path("/sys/class/devfreq/17000000.gpu/device/load")
MISSING_LOAD = re.compile(r"\bGR3D_FREQ @\[(\d+)\]")


def main():
    failed = False
    with subprocess.Popen(["/usr/bin/tegrastats"], stdout=subprocess.PIPE, text=True) as proc:
        for line in proc.stdout:
            match = MISSING_LOAD.search(line)
            if match:
                try:
                    load = int(LOAD.read_text())
                    if not 0 <= load <= 1000:
                        raise ValueError(f"GPU load outside 0..1000: {load}")
                    field = f"GR3D_FREQ {(load + 5) // 10}%@[{match[1]}]"
                    line = line[:match.start()] + field + line[match.end():]
                    failed = False
                except (OSError, ValueError) as exc:
                    if not failed:
                        print(f"GR3D: {exc}", file=sys.stderr, flush=True)
                    failed = True
            print(line, end="", flush=True)
        return proc.wait()


if __name__ == "__main__":
    sys.exit(main())
