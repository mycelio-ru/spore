"""Exercise the actual helper and agent across two Spore processes without SDR or ONNX."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
from threading import Event

from run import PROJECT, echo, mock_model, settings

PEER = """
[logging]
level = "info"
[[module]]
name = "peer"
entrypoint = "peer.js"
[[instance]]
id = "peer"
module = "peer"
[[instance.scheduler]]
min = 1
max = 1
restart = {policy="never"}
"""

# Test the message protocol with a deterministic transcript instead of microphone input.
SPEECH = """
export async function transcribe(pcm) {
    return ["", "запомни маяк синий", "какой маяк", "задержка",
            "погода в москве", "а в казани", "курс рубля", "найди в интернете",
            "адрес музея в питере", "дай кратко сводку новостей пять пунктов", "уточни прогноз"][pcm[0]];
}
"""

VOICE = """
export async function synthesize(text) {
    if (!["Принято.", "поиск сейчас недоступен", "не удалось проверить сведения",
          "не могу ответить повторите позже"].includes(text))
        throw Error("Unexpected text passed to speech synthesis");
    return {pcm: new Float32Array([1]), spoken: text, voice: "F"};
}
"""

DRIVER = """
const rx = Channel.get("recordings"), tx = Channel.get("replies");
const send = (id, name, value) => rx.send(Message.builder().setField("id", Codec.marshal(id))
    .setField(name, value).build());
async function ask(id, code) {
    await send(id, "pcm", Bytes.copyFrom(new Uint8Array(new Float32Array([code]).buffer)));
    const ack = await tx.recv();
    if (Codec.unmarshal(ack.getField("id")) !== id || !!ack.getField("ack") !== !!code)
        throw Error("Unexpected acknowledgement");
    if (!code || code === 3) return;
    const reply = await tx.recv();
    if (!reply.getField("pcm") || Codec.unmarshal(reply.getField("id")) !== id)
        throw Error("Unexpected answer");
    await send(id, "status", Codec.marshal("sent"));
}
"""


def exercise(work, endpoint, actions, expected, search=None):
    channels = (echo.PROJECT / "speech.toml").read_text()
    extra, variables = settings(work / "archive", *endpoint, search=search)
    config = channels[channels.index("[[channel]]"):] + PEER + extra
    (work / "config.toml").write_text(config)
    (work / "peer.js").write_text(DRIVER + actions)
    log = work / "spore.log"
    with log.open("w") as out, subprocess.Popen(
            [echo.SPORE, "serve", "--config", "config.toml"], cwd=work, env=dict(os.environ, **variables),
            stdout=out, stderr=subprocess.STDOUT) as proc:
        try:
            deadline = time.monotonic() + 15
            while expected not in log.read_text():
                if proc.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError(log.read_text())
                time.sleep(0.02)
            if echo.stop(proc):
                raise RuntimeError(log.read_text())
        finally:
            if proc.poll() is None:
                proc.kill()


def mock_search(work, respond, actions, expected):
    queries = []

    def mcp(request):
        if request["method"] == "tools/list":
            schema = {"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]}
            return {"resultType": "complete", "tools": [{"name": "tavily_search", "inputSchema": schema}]}
        assert request["method"] == "tools/call" and request["params"]["name"] == "tavily_search"
        queries.append(request["params"]["arguments"])
        data = ({"code": "ip_rate_limit_exceeded"} if queries[-1]["query"] == "курс рубля"
                else {"results": ["дождь"]})
        return {"resultType": "complete", "structuredContent": data}

    def chat(request):
        assert [t["function"]["name"] for t in request["tools"]] == ["web_search"]
        answer = respond(request["messages"])
        if not isinstance(answer, dict):
            return answer
        return {"id": f"call-{len(queries)}", "type": "function",
                "function": {"name": "web_search", "arguments": json.dumps(answer)}}

    with mock_model(chat, mcp) as endpoint:
        search = (endpoint[0].removesuffix("v1/") + "mcp", "test-search")
        exercise(work, endpoint, actions, expected, search)
    return queries


def check_search(work):
    results = []
    requests = [
        {"query": "погода в Москве"},
        {"query": "погода в Казани"},
        {"query": "курс рубля"},
        {"query": "Санкт-Петербург, адрес Hermitage 2026", "include_domains": ["hermitagemuseum.org"]},
        {"query": "сводка новостей сегодня пять главных событий",
         "max_results": 6, "time_range": "day", "topic": "news"},
    ]

    def respond(messages):
        last = messages[-1]
        if last["role"] == "user" and last["content"].endswith("найди в интернете"):
            return "Принято."
        if last["role"] == "tool":
            results.append(last["content"])
            return "Принято."
        return requests[len(results)]

    queries = mock_search(work, respond, """
        await ask(6,4);
        await ask(7,5);
        await ask(8,6);
        await ask(9,7);
        await ask(10,8);
        await ask(11,9);
    """, "Radio 11 sent ok")
    assert queries == requests, queries
    assert "дождь" in results[0] and "ip_rate_limit_exceeded" in results[2]
    for i, status in [(6, "ok"), (7, "ok"), (8, "ip_rate_limit_exceeded"),
                      (9, None), (10, "ok"), (11, "ok")]:
        turn = json.loads(next((work / "archive").glob(f"*/{i}/record.json")).read_text())
        assert turn.get("search") == status, turn
        assert turn["spoken"] == ("поиск сейчас недоступен" if i == 8 else "Принято.")
    print("Search verified: MCP arguments, follow-up, skipped call and rate limit")


def check_repeated_search(work):
    messages = []
    release = Event()
    answers = iter([
        {"query": "погода в Москве"}, "Принято.",
        'web_search({"query":"текст вместо вызова"})', {"query": "погода в Казани"}, "Принято.",
        "Принято.", {"query": "текущая погода в Казани"}, "Принято.",
        "query: прогноз", '{"query":"прогноз"}',
        {"query": "уточни прогноз"}, 'web_search({"query":"ещё поиск"})',
        "query: задержка", None,
    ])

    def respond(history):
        messages.append(history)
        answer = next(answers)
        if answer is None:
            (work / "archive/retrying").touch()
            release.wait(12)
        return answer

    try:
        queries = mock_search(work, respond, """
            await ask(12,4);
            await ask(13,5);
            await ask(14,5);
            await ask(15,10);
            await ask(16,10);
            await ask(17,3);
            while (!Volume.get("archive").find({filter:f=>f.path==="retrying"}).length) {}
            await send(17, "status", Codec.marshal("canceled"));
        """, "Radio 17 canceled ok")
    finally:
        release.set()
    assert len(messages) == 14
    canceled, = (work / "archive").glob("*/17/record.json")
    assert json.loads(canceled.read_text())["retryTaskId"] and not canceled.with_name("reply.f32").exists()
    assert [q["query"] for q in queries] == [
        "погода в Москве", "погода в Казани", "текущая погода в Казани", "уточни прогноз"]
    assert messages[3][-1]["content"].endswith("а в казани")
    assert any(m["content"].endswith("погода в москве") for m in messages[3] if m["role"] == "user")
    assert messages[4][-1]["role"] == "tool" and "дождь" in messages[4][-1]["content"]
    for i in range(12, 17):
        turn = json.loads(next((work / "archive").glob(f"*/{i}/record.json")).read_text())
        assert ("retryTaskId" in turn) == (i in (13, 14, 15)), turn
        if i <= 14:
            assert turn["search"] == "ok" and turn["spoken"] == "Принято.", turn
        elif i == 15:
            assert turn["search"] == "NO_SEARCH_RESULT" and turn["spoken"] == "не удалось проверить сведения", turn
        else:
            assert turn["error"] == "UNSPEAKABLE_REPLY" and turn["spoken"] == "не могу ответить повторите позже", turn
    print("Repeated search verified: one correction, real MCP results, no tool text in speech")


def main():
    with tempfile.TemporaryDirectory() as directory:
        work = Path(directory)
        archive = work / "archive"
        archive.mkdir()
        (work / "lib").mkdir()
        (work / "lib/speech.js").write_text(SPEECH)
        (work / "lib/voice.js").write_text(VOICE)
        shutil.copyfile(PROJECT / "helper.js", work / "speech.js")
        calls = []
        release = Event()

        def respond(request):
            assert not request.get("tools")
            messages = request["messages"]
            calls.append(messages)
            if messages[-1]["content"].endswith("задержка"):
                (archive / "started").touch()
                release.wait(12)
                return None
            return "Принято."

        with mock_model(respond) as endpoint:
            try:
                exercise(work, endpoint, """
                    await ask(1, 0);
                    await ask(2, 1);
                    await ask(3, 2);
                    await ask(4, 3);
                    while (!Volume.get("archive").find({filter:f=>f.path==="started"}).length) {}
                    await send(4, "status", Codec.marshal("canceled"));
                    await ask(5, 2);
                """, "Radio 5 sent ok")
            finally:
                release.set()
            first, = archive.glob("*/4/record.json")
            original = first.parents[1]
            record = lambda i: json.loads((original / str(i) / "record.json").read_text())
            assert record(1)["status"] == "skipped"
            assert record(2)["saved"] and record(3)["status"] == "sent"
            assert record(4)["status"] == "canceled" and not first.with_name("reply.f32").exists()
            assert len(calls) == 4 and any(m["role"] == "assistant" for m in calls[1])
            assert "задержка" not in str(calls[3])
            exercise(work, endpoint, "await ask(1, 2);", "Radio 1 sent ok")
            assert len(calls) == 5 and not any(m["role"] == "assistant" for m in calls[-1])
            assert "маяк синий" in calls[-1][-1]["content"]
            assert len(list(archive.glob("*/1/record.json"))) == 2
            print("Dialog verified: empty input, memory, history, cancellation and fresh context after restart")
        check_search(work)
        check_repeated_search(work)


if __name__ == "__main__":
    main()
