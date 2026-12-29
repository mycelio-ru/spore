"""Small line-oriented MCP peer for runtime integration tests."""
import json
import os
import sys

assert sys.argv[1:] == ["literal $HOME ; space"]
assert "HOME" not in os.environ
log = open("trace", "a", encoding="utf-8", buffering=1)
print("start", file=log)
print("diagnostic", file=sys.stderr)
count = 0

def send(message):
    print(json.dumps({"jsonrpc": "2.0", **message}), flush=True)

for line in sys.stdin:
    request = json.loads(line)
    assert request["jsonrpc"] == "2.0"
    params = request["params"]
    assert params.pop("_meta") == {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
    }
    result = {"resultType": "complete"}
    if request["method"] == "tools/list":
        assert not params
        print("list", file=log)
        result["tools"] = [
            {"name": name, "inputSchema": {"type": "object", "required": ["key"],
             "properties": {"key": {"type": "string"}}}}
            for name in ("next", "current")
        ]
    else:
        assert request["method"] == "tools/call"
        assert set(params) == {"name", "arguments"}
        assert set(params["arguments"]) == {"key"}
        key = params["arguments"]["key"]
        print(params["name"], key, file=log)
        if key == "crash":
            sys.exit(1)
        if key == "oversize":
            print("x" * (1024 * 1024 + 1), flush=True)
            continue
        if key == "wait":
            cancel = json.loads(sys.stdin.readline())
            assert cancel["method"] == "notifications/cancelled"
            assert cancel["params"]["requestId"] == request["id"]
            print("cancel", file=log)
            continue
        if params["name"] == "next":
            count += 1
        else:
            assert params["name"] == "current"
        send({"method": "notifications/progress", "params": {}})
        result["content"] = [{"type": "text", "text": str(count)}]
        result["structuredContent"] = {"key": key, "count": count}
    send({"id": request["id"], "result": result})
print("stop", file=log)
