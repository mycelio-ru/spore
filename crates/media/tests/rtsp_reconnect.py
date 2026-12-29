"""Run after cargo build -p spore with MediaMTX listening on localhost:8554."""
from contextlib import contextmanager
from pathlib import Path
import signal
import select
import socket
import subprocess
import tempfile
import time
from uuid import uuid4

SPORE = Path("target/debug/spore").resolve()
GRAB = 'const g = Grabber.builder().setUrl(Instance.getVar("url")).build();'
ONE = GRAB + 'await g.grab();'


@contextmanager
def process(args, **options):
    child = subprocess.Popen(args, **options)
    try:
        yield child
    finally:
        if child.poll() is None:
            child.kill()
        child.wait()


@contextmanager
def instance(url, js):
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        (root / "main.js").write_text(js)
        (root / "config.toml").write_text(f'''
[logging]
level = "info"
[runtime]
module_dir = "."
[[module]]
name = "main"
entrypoint = "main.js"
[[instance]]
id = "test"
module = "main"
[[instance.vars]]
url = "{url}"
[[instance.scheduler]]
min = 1
max = 1
restart = {{ policy = "never" }}
''')
        log = root / "log"
        with log.open("wb") as out, process(
            [SPORE, "serve", "--config", root / "config.toml"],
            stdout=out, stderr=subprocess.STDOUT
        ) as child:
            yield child, log


def publisher(url, width):
    return process(["ffmpeg", "-nostdin", "-v", "error", "-re", "-f", "lavfi",
                    "-i", f"testsrc2=size={width}x64:rate=15", "-c:v", "libx264",
                    "-tune", "zerolatency", "-g", "15", "-f", "rtsp", "-rtsp_transport", "tcp", url])


def wait_for_log(child, log, text, timeout=15):
    end = time.monotonic() + timeout
    while time.monotonic() < end and child.poll() is None:
        if text in log.read_text():
            return
        time.sleep(0.05)
    raise RuntimeError(log.read_text())


def finish(child, log, timeout, expected="Instance completed"):
    wait_for_log(child, log, "Runtime idle", timeout)
    child.send_signal(signal.SIGINT)
    assert child.wait(timeout=2) == 0 and expected in log.read_text(), log.read_text()


def recovery():
    url = "rtsp://127.0.0.1:8554/test-" + uuid4().hex
    with instance(url, GRAB + '''
let first = false;
for (;;) {
    const frame = await g.grab();
    if (frame.width === 96 && !first) { first = true; console.log("first stream"); }
    if (first && frame.width === 128) break;
}
await g.close();
''') as (child, log):
        with publisher(url, 96):
            wait_for_log(child, log, "first stream")
        time.sleep(1)
        start = time.monotonic()
        with publisher(url, 128):
            finish(child, log, 20)
        print(f"new frames after republish: {time.monotonic()-start:.2f}s", flush=True)


@contextmanager
def listener():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        sock.listen()
        sock.settimeout(8)
        yield sock, f"rtsp://127.0.0.1:{sock.getsockname()[1]}/test"


def respond(sock, status):
    conn, _ = sock.accept()
    with conn:
        conn.settimeout(3)
        data = b""
        while b"\r\n\r\n" not in data:
            part = conn.recv(4096)
            assert part
            data += part
        # FFmpeg proceeds from OPTIONS to DESCRIBE on the same connection.
        if data.startswith(b"OPTIONS"):
            conn.sendall(b"RTSP/1.0 200 OK\r\nCSeq: 1\r\nPublic: OPTIONS, DESCRIBE\r\n\r\n")
            assert conn.recv(4096).startswith(b"DESCRIBE")
        conn.sendall(f"RTSP/1.0 {status}\r\nCSeq: 2\r\n\r\n".encode())


def failures():
    for status, expected in [("401 Unauthorized", "authorization"), ("403 Forbidden", "authorization"),
                             ("415 Unsupported Media Type", "format")]:
        with listener() as (sock, url), instance(url, ONE) as (child, log):
            respond(sock, status)
            finish(child, log, 4, expected)
    with listener() as (sock, url), instance(url, ONE) as (child, log):
        # Never answer the handshake. A fresh TCP connection marks each attempt.
        start = time.monotonic()
        attempts = 0
        while child.poll() is None and time.monotonic()-start < 30:
            if "Runtime idle" in log.read_text():
                break
            if select.select([sock], [], [], 0.1)[0]:
                conn, _ = sock.accept()
                with conn:
                    conn.settimeout(10)
                    while conn.recv(4096):
                        pass
                attempts += 1
        elapsed = time.monotonic()-start
        finish(child, log, 2, "budget exhausted")
        assert 24 <= elapsed <= 28 and attempts >= 3, (elapsed, attempts)
        print(f"stalled source: {attempts} attempts in {elapsed:.2f}s", flush=True)


def cancellations():
    with listener() as (sock, url), instance(url, GRAB + """
const pending = g.grab().then(() => { throw Error("unexpected frame") }, () => {});
await Atomics.waitAsync(new Int32Array(new SharedArrayBuffer(4)),0,0,500).value;
const start = Date.now();
await g.close();
await pending;
console.log("close during read (ms)", Date.now() - start);
""") as (child, log):
        conn, _ = sock.accept()
        with conn:
            conn.settimeout(3)
            assert conn.recv(4096)
            finish(child, log, 3)
        print(next(line for line in log.read_text().splitlines() if "close during read" in line), flush=True)
    with listener() as (sock, url), instance(url, ONE) as (child, log):
        respond(sock, "404 Not Found")
        respond(sock, "404 Not Found")
        time.sleep(0.1)  # Inside the 500ms delay after the second failure.
        start = time.monotonic()
        child.send_signal(signal.SIGINT)
        assert child.wait(timeout=2) == 0, log.read_text()
        print(f"shutdown during backoff: {time.monotonic()-start:.3f}s", flush=True)


def output_loss():
    # A disposable RTSP listener lets us disconnect the actual receiver.
    with listener() as (_, url):
        pass
    with tempfile.TemporaryDirectory() as work:
        source = Path(work) / "in.mkv"
        subprocess.run(["ffmpeg","-v","error","-f","lavfi","-i","testsrc2=size=128x96",
                        "-frames:v","1","-c:v","libx264", source], check=True)
        js = f'const g = Grabber.builder().setUrl("{source}").build();' + '''
const frame = await g.grab();
await g.close();
const r = Recorder.builder().setUrl(Instance.getVar("url")).build();
for (;;) await r.record(frame);
'''
        with process(["ffmpeg","-nostdin","-v","error","-rtsp_flags","listen","-rtsp_transport","tcp",
                      "-i",url,"-f","null","-","-progress","pipe:1"],stdout=subprocess.PIPE) as receiver:
            time.sleep(.25)
            with instance(url, js) as (child, log):
                assert select.select([receiver.stdout], [], [], 15)[0] and receiver.stdout.readline()
                start = time.monotonic()
                receiver.kill()
                receiver.wait()
                finish(child, log, 8, "FFmpeg")
                print(f"publisher error after receiver loss: {time.monotonic()-start:.2f}s", flush=True)


if __name__ == "__main__":
    recovery()
    failures()
    cancellations()
    output_loss()
