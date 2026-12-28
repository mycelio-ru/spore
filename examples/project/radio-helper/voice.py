"""Local text frontend for the tiny-voca-ru graph running in Spore."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import secrets
from threading import Thread

from tiny_voca_ru import normalize, phonemize


def phrase(text, voice):
    if not isinstance(text, str) or not 1 <= len(text) <= 200:
        raise ValueError("Invalid text length")
    spoken = normalize(text)
    phones = phonemize(spoken, stress="lite", normalize="none")
    if len(phones) > 500:
        raise ValueError("Too many phonemes")
    packed = ["FM".index(voice)]
    for token, stress in zip(phones.ids, phones.stress, strict=True):
        packed.extend((token, stress))
    return {"spoken": spoken, "voice": voice, "input": packed}


@contextmanager
def frontend(voice):
    phrase("Проверка связи.", voice)  # Load the stress dictionary before starting RX.
    auth = "Bearer " + secrets.token_hex(24)

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            if self.path != "/phrase" or self.headers.get("Authorization") != auth:
                return self.send_error(403)
            try:
                size = int(self.headers.get("Content-Length", "0"))
                if not 0 < size <= 1024:
                    return self.send_error(413)
                text = self.rfile.read(size).decode("utf-8")
                body = json.dumps(phrase(text, voice), ensure_ascii=False).encode()
            except ValueError:
                return self.send_error(422)
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}/", auth
        finally:
            server.shutdown()
            thread.join()
