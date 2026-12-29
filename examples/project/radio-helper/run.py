"""Simulate Radio Helper. Only --cloud --ptt SERIAL enables live transmission."""
import argparse
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import shutil
import sys
import tempfile
from threading import Thread

PROJECT = Path(__file__).resolve().parent
sys.path.insert(0, str(PROJECT.parent))
sys.dont_write_bytecode = True
from echo import run as echo

ANSWER = "У радуги 7 цветов."
TAVILY = "https://mcp.tavily.com/mcp/"


@contextmanager
def mock_model(respond, mcp=None):
    class Chat(BaseHTTPRequestHandler):
        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if self.path == "/mcp" and mcp:
                if self.headers.get("Authorization") != "Bearer test-search":
                    return self.send_error(401)
                return self.reply({"jsonrpc": "2.0", "id": request["id"], "result": mcp(request)})
            if self.path != "/v1/chat/completions" or request.get("enable_thinking") is not False:
                return self.send_error(400)
            answer = respond(request)
            if answer is None:
                # The cancellation test has already closed the HTTP request.
                return
            if not answer:
                return self.send_error(503)
            reply = {"role": "assistant", "content": answer}
            if isinstance(answer, dict):
                reply.update(content=None, tool_calls=[answer])
            reason = "tool_calls" if "tool_calls" in reply else "stop"
            self.reply({"choices": [{"message": reply, "finish_reason": reason}]})

        def reply(self, result):
            body = json.dumps(result).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(("127.0.0.1", 0), Chat) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}/v1/", "simulation"
        finally:
            server.shutdown()
            thread.join()


@contextmanager
def model(cloud, failure):
    if cloud:
        yield os.environ["RADIO_BASE_URL"], os.environ["RADIO_API_KEY"]
        return

    def respond(request):
        if not failure and "источником света" in request["messages"][-1]["content"]:
            return ANSWER
        return ""

    with mock_model(respond) as endpoint:
        yield endpoint


def prepare(work, serial, archive, url, key, frontend, search=None):
    env = echo.prepare(work, serial, True, worker=PROJECT / "helper.js")
    config = work / "config.toml"
    config.chmod(0o600)
    base = config.read_text().replace('speech = "${SPORE_SPEECH}"', 'speech = "${SPORE_SPEECH}"\nhelper = true')
    base = base.replace('path = "models/tts.onnx"', 'path = "models/tiny-voca-ru.onnx"')
    shutil.copyfile(PROJECT / "voice.js", work / "lib/voice.js")
    base += """
[[http-client]]
id = "phonemes"
base_url = "${SPORE_PHONEMES_URL}"
headers = { Authorization = "${SPORE_PHONEMES_AUTH}" }
timeout = "3s"
max_response_size = "16KiB"
"""
    # Never drop a cancellation. A stale response must not block a newer one.
    base = base.replace('capacity = 1\npolicy = "drop"', 'capacity = 8\npolicy = "block"', 1)
    base = base.replace('capacity = 1\npolicy = "drop"', 'capacity = 2\npolicy = "drop"', 1)
    extra, variables = settings(archive, url, key, live=bool(serial), search=search)
    config.write_text(base + "\n" + extra)
    return dict(env, **variables, SPORE_PHONEMES_URL=frontend[0], SPORE_PHONEMES_AUTH=frontend[1])


def settings(archive, url, key, *, live=False, search=None):
    template = (PROJECT / "config.toml").read_text()
    values = {"ARCHIVE": str(archive), "BASE_URL": url.rstrip("/") + "/", "API_KEY": key,
              "TOOLS": json.dumps(["web_search"] if search else []),
              "STEPS": "2" if search else "1",
              "DB_NAME": "radio" if live else "radio_test",
              "DATABASE": os.getenv("RADIO_DB_URL", "ws://127.0.0.1:18000")}
    if search:
        template += "\n" + (PROJECT / "search.toml").read_text()
        values.update(SEARCH_URL=search[0], SEARCH_AUTH="Bearer " + search[1])
    return template, {"SPORE_" + name: value for name, value in values.items()}


def simulate(work, env, archive, cloud, failure, voice):
    trace, _ = echo.capture(work, env, 2, lambda log: "Radio 2 sent" in log)
    events = trace.read_text().splitlines()
    if events.count("start tx") != 2 or events[:4] != ["setup rx", "start rx", "carrier off", "carrier off"]:
        raise RuntimeError(f"Unexpected radio transitions: {events}")
    if abs((work / "echo1.cs8").stat().st_size / 24000000 - 0.4) > 0.015:
        raise RuntimeError("Unexpected acknowledgement length")
    turns = list(archive.glob("*/2/record.json"))
    if len(turns) != 1:
        raise RuntimeError("Expected one conversation")
    turn = json.loads(turns[0].read_text())
    first = json.loads((turns[0].parents[1] / "1/record.json").read_text())
    if (first["status"] != "canceled" or turn["status"] != "sent" or
            "источником света" not in turn["text"] or not turn.get("taskId")):
        raise RuntimeError("Unexpected transcription, task or cancellation")
    if failure:
        if turn.get("error") != "MODEL_UNAVAILABLE" or "повторите позже" not in turn["spoken"]:
            raise RuntimeError("Expected local fallback after HTTP 503")
    elif turn.get("error") or not turn.get("answer") or (not cloud and turn["spoken"] != "У радуги семь цветов."):
        raise RuntimeError(f"Expected a synthesized agent answer, got {turn.get('error')}")
    if turn["voice"] != voice:
        raise RuntimeError("Unexpected tiny-voca-ru voice")
    samples = memoryview(turns[0].with_name("reply.f32").read_bytes()).cast("f")
    if not 0.67 <= max(map(abs, samples)) <= 0.68:
        raise RuntimeError("Unexpected speech peak before NFM modulation")
    duration = len(samples) / 48000
    echo.check_reply(work / "echo2.cs8", duration, speech=True)
    print(f"Agent {turn['agentMs']:.0f} ms, tiny-voca-ru {voice} {turn['synthesisMs']:.0f} ms, "
          f"audio ready in {turn['readyMs']:.0f} ms, speech {duration:.2f} s")
    if cloud and turn["readyMs"] > 15000:
        raise RuntimeError("Audio preparation exceeded 15 seconds")
    print("Radio Helper verified: cancellation, acknowledgement, agent, audio archive, TX and RX")


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--cloud", action="store_true", help="send transcripts to Model Studio")
    mode.add_argument("--failure", action="store_true", help="simulate HTTP 503")
    parser.add_argument("--search", action="store_true", help="allow one Tavily MCP search per cloud task")
    parser.add_argument("--voice", choices=("F", "M"), default="F", help="tiny-voca-ru voice (default F)")
    parser.add_argument("--ptt", metavar="SERIAL", help="enable live TX on an isolated bench")
    args = parser.parse_args()
    search = None
    if args.search:
        if not args.cloud:
            parser.error("--search requires --cloud")
        keyfile = echo.ROOT / ".tmp" / "tavily"
        token = os.environ.pop("TAVILY_API_KEY", "").strip()
        if not token and keyfile.is_file():
            token = keyfile.read_text().strip()
        if not token or not token.isascii() or not token.isprintable() or " " in token:
            parser.error("Set TAVILY_API_KEY or put one key in .tmp/tavily")
        search = (TAVILY, token)
    if args.ptt is not None and (not args.cloud or not re.fullmatch(r"[a-fA-F0-9]{32}", args.ptt)):
        parser.error("--ptt requires --cloud and the full 32-digit hexadecimal serial")
    for name in ("RADIO_DB_USER", "RADIO_DB_PASSWORD") + (
            ("RADIO_BASE_URL", "RADIO_API_KEY") if args.cloud else ()):
        if not os.getenv(name):
            parser.error(f"Set {name} first")
    if args.cloud and not os.environ["RADIO_BASE_URL"].startswith("https://"):
        parser.error("Use an HTTPS Model Studio endpoint")
    if not all(p.is_file() for p in (echo.SPORE, *echo.PLUGINS)):
        parser.error("Build spore, nfm and its examples in release mode first")
    if not all((echo.PROJECT / "models" / name).is_file() for name in ("asr.onnx", "tiny-voca-ru.onnx")):
        parser.error("Run prepare_voice.py first")
    from voice import frontend
    with (tempfile.TemporaryDirectory(prefix="spore-radio-") as directory,
          model(args.cloud, args.failure) as endpoint, frontend(args.voice) as local):
        work = Path(directory)
        archive = (PROJECT if args.ptt else work) / "archive"
        archive.mkdir(mode=0o700, exist_ok=True)
        env = prepare(work, args.ptt, archive, *endpoint, frontend=local, search=search)
        if args.ptt:
            return echo.live(work, env)
        simulate(work, env, archive, args.cloud, args.failure, args.voice)


if __name__ == "__main__":
    raise SystemExit(main())
