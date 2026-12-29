"""Run finite example workloads against a long-lived Spore server."""
from pathlib import Path
import signal
import subprocess
import tempfile
import time


def serve_check(binary, cwd, config, instances, timeout, *, env=None, log=None):
    with tempfile.TemporaryDirectory() as work:
        path = log or Path(work) / "serve.log"
        with path.open("wb") as out, subprocess.Popen(
            [binary, "serve", "--config", config], cwd=cwd, env=env,
            stdout=out, stderr=subprocess.STDOUT,
        ) as child:
            try:
                deadline = time.monotonic() + timeout
                while child.poll() is None and time.monotonic() < deadline:
                    text = path.read_text(errors="replace")
                    if "Runtime idle" in text:
                        child.send_signal(signal.SIGINT)
                        if child.wait(timeout=2) == 0 and text.count("Instance completed") == instances:
                            return text
                        break
                    time.sleep(0.05)
                raise RuntimeError(f"Spore did not complete {config}\n{path.read_text(errors='replace')}")
            finally:
                if child.poll() is None:
                    child.kill()
