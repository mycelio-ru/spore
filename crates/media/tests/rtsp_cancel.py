"""Manual check against a local MediaMTX publishing /camera."""
import os
import select
import socket
import subprocess
import time
from uuid import uuid4


def interrupt(stage, args, wait_ready):
    child = subprocess.Popen(
        ["ffmpeg", "-nostdin", "-v", "error", *args],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
    )
    try:
        wait_ready(child)
        if child.poll() is not None:
            raise RuntimeError(f"{stage}: FFmpeg exited before cancellation")
        start = time.monotonic()
        child.kill()
        child.wait(timeout=2)
        print(f"{stage}: FFmpeg reaped in {time.monotonic() - start:.3f}s")
    finally:
        if child.poll() is None:
            child.kill()
        child.wait()
        child.stdout.close()


def output_started(child):
    if not select.select([child.stdout], [], [], 20)[0] or not os.read(child.stdout.fileno(), 1):
        raise RuntimeError("no frame or publication progress")


if __name__ == "__main__":
    from contextlib import ExitStack

    with ExitStack() as peers:
        listener = peers.enter_context(socket.socket())
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        listener.settimeout(10)

        def pending_open(child):
            conn, _ = listener.accept()
            peers.enter_context(conn)
            conn.settimeout(5)
            if not conn.recv(4096):
                raise RuntimeError("no RTSP handshake")
            # Leave OPTIONS unanswered until the child is reaped.

        interrupt("open", ["-rtsp_transport", "tcp", "-i",
                  f"rtsp://127.0.0.1:{listener.getsockname()[1]}/wait", "-f", "null", "-"],
                  pending_open)

    interrupt("read", ["-rtsp_transport", "tcp", "-i", "rtsp://127.0.0.1:8554/camera",
              "-map", "0:v:0", "-f", "rawvideo", "pipe:1"], output_started)
    interrupt("publish", ["-re", "-f", "lavfi", "-i", "testsrc2=size=128x96:rate=15",
              "-c:v", "libx264", "-tune", "zerolatency", "-progress", "pipe:1",
              "-f", "rtsp", "-rtsp_transport", "tcp",
              f"rtsp://127.0.0.1:8554/spore-probe-{uuid4().hex}"], output_started)
