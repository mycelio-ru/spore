# /// script
# requires-python = ">=3.11"
# dependencies = [
#     "google-adk[a2a]==2.17.1", "a2a-sdk[http-server]==1.4.1",
#     "httpx==0.29.0", "starlette==1.11.2", "uvicorn==0.58.0",
# ]
# ///
"""Exercise Spore and Google ADK over loopback, without model credentials."""

import asyncio
import socket
import sys
import tempfile
from pathlib import Path
from uuid import uuid4

import httpx
import uvicorn
from a2a.client import ClientConfig, ClientFactory
from a2a.types import (
    CancelTaskRequest, GetTaskRequest, Message, Part, Role, SendMessageRequest,
    SubscribeToTaskRequest, TaskState,
)
from a2a.utils.errors import TaskNotFoundError
from google.adk.a2a.utils.agent_to_a2a import to_a2a
from google.adk.agents import BaseAgent
from google.adk.agents.remote_a2a_agent import RemoteA2aAgent
from google.adk.events import Event
from google.adk.runners import InMemoryRunner
from google.genai import types
from starlette.responses import JSONResponse

HOST = "127.0.0.1"
CARD = "/.well-known/agent-card.json"


class Echo(BaseAgent):
    async def _run_async_impl(self, ctx):
        text = ctx.user_content.parts[0].text
        yield Event(author=self.name, content=types.Content(
            role="model", parts=[types.Part(text="ADK " + text)]))


async def chat(request):
    messages = (await request.json())["messages"]
    text = messages[-1]["content"]
    if text == "ask":
        call = {"id": "q", "type": "function", "function": {
            "name": "request_input", "arguments": '{"question":"Where?"}'
        }}
        choice = {"finish_reason": "tool_calls", "message": {
            "role": "assistant", "content": None, "tool_calls": [call]
        }}
    else:
        message = {"role": "assistant", "content": "Spore " + text}
        choice = {"finish_reason": "stop", "message": message}
    return JSONResponse({"choices": [choice]})


def send(client, text, **ids):
    message = Message(role=Role.ROLE_USER, message_id=str(uuid4()), parts=[Part(text=text)], **ids)
    return client.send_message(SendMessageRequest(message=message))


async def check_controls(client, base, other):
    waiting = [e async for e in send(client, "ask")]
    task = await client.get_task(GetTaskRequest(id=waiting[0].task.id))
    assert task.status.state == TaskState.TASK_STATE_INPUT_REQUIRED, task
    assert task.status.message.parts[0].text == "Where?"
    async with httpx.AsyncClient(headers={"Authorization": f"Bearer {other}"}, trust_env=False) as http:
        foreign = await ClientFactory(ClientConfig(httpx_client=http)).create_from_url(base)
        try:
            await foreign.get_task(GetTaskRequest(id=task.id))
        except TaskNotFoundError:
            pass
        else:
            raise AssertionError("foreign task visible")
    async for _ in send(client, "east", task_id=task.id, context_id=task.context_id):
        pass
    done = await client.get_task(GetTaskRequest(id=task.id))
    assert done.status.state == TaskState.TASK_STATE_COMPLETED, done
    assert done.artifacts[0].parts[0].text == "Spore east", done

    # Drop the initial stream and resume by task ID without another SendMessage.
    stream = send(client, "ask")
    tid = (await anext(stream)).task.id
    await stream.aclose()
    events = [e async for e in client.subscribe(SubscribeToTaskRequest(id=tid))]
    assert events[0].task.id == tid, events
    canceled = await client.cancel_task(CancelTaskRequest(id=tid))
    assert canceled.status.state == TaskState.TASK_STATE_CANCELED, canceled
    print("Python SDK -> Spore input, isolation, resubscribe, cancellation OK")


def listen():
    sock = socket.socket()
    sock.bind((HOST, 0))
    return sock


async def check(base, token, other):
    async with httpx.AsyncClient(headers={"Authorization": f"Bearer {token}"}, trust_env=False) as http:
        for streaming in (False, True):
            config = ClientConfig(httpx_client=http, streaming=streaming)
            client = await ClientFactory(config).create_from_url(base)
            events = [e async for e in send(client, "test")]
            assert events[0].HasField("task"), events
            task = await client.get_task(GetTaskRequest(id=events[0].task.id))
            assert task.status.state == TaskState.TASK_STATE_COMPLETED, task
            assert task.artifacts[0].parts[0].text == "Spore test", task
            if streaming and len(events) > 1:
                assert events[-1].status_update.status.state == TaskState.TASK_STATE_COMPLETED
            print(f"Python SDK -> Spore streaming={streaming} OK")
        await check_controls(client, base, other)
        agent = RemoteA2aAgent(name="spore", agent_card=base + CARD, httpx_client=http)
        async with InMemoryRunner(agent=agent, app_name="interop") as runner:
            events = await runner.run_debug("hello", quiet=True)
            assert any(p.text == "Spore hello" for e in events if e.content for p in e.content.parts), events
        print("ADK -> Spore OK")


async def run(binary, folder, adk):
    with listen() as sock:
        port = sock.getsockname()[1]
    base = f"http://{HOST}:{port}"
    token, other = uuid4().hex, uuid4().hex
    (folder / "config.toml").write_text(f"""
[logging]
level = "info"
[[http-server]]
id = "test"
listen = "{HOST}:{port}"
[[model]]
id = "local"
engine = "openai-chat"
model = "local"
base_url = "{adk}/v1/"
[[principal]]
id = "tester"
[[principal]]
id = "other"
[[agent]]
id = "echo"
model = "local"
instruction = "Echo the request."
tools = ["request_input"]
[[agent.expose]]
http_server = "test"
path = "/rpc"
[[agent.expose.clients]]
principal = "tester"
token = "{token}"
[[agent.expose.clients]]
principal = "other"
token = "{other}"
[[agent]]
id = "remote"
[agent.a2a]
card_url = "{adk}{CARD}"
[[module]]
name = "app"
entrypoint = "main.js"
[[instance]]
id = "app"
module = "app"
[[instance.scheduler]]
min = 1
max = 1
restart = {{policy = "never"}}
""")
    (folder / "main.js").write_text("""
const remote = Agent.get("remote");
const task = remote.run(remote.tasks.create(Task.builder().setMessage("hello").build()));
await task.wait();
if (task.status !== "completed" || task.result.message.content !== "ADK hello")
    throw Error(task.error?.code ?? task.status);
console.log("Spore -> ADK OK");
""")
    proc = await asyncio.create_subprocess_exec(
        binary, "serve", cwd=folder, stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.STDOUT,
    )
    try:
        async for line in proc.stdout:
            print(line.decode().strip())
            if b"Spore -> ADK OK" in line:
                break
        else:
            raise RuntimeError("Spore stopped before ADK replied")
        await check(base, token, other)
    finally:
        if proc.returncode is None:
            proc.terminate()
        await proc.communicate()


async def main():
    binary = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as tmp, listen() as sock:
        port = sock.getsockname()[1]
        app = to_a2a(Echo(name="echo", description="Echo text"), host=HOST, port=port)
        app.add_route("/v1/chat/completions", chat, methods=["POST"])
        server = uvicorn.Server(uvicorn.Config(app, log_level="warning"))
        serving = asyncio.create_task(server.serve(sockets=[sock]))
        try:
            async with asyncio.timeout(25):
                while not server.started:
                    if serving.done():
                        await serving
                        raise RuntimeError("ADK did not start")
                    await asyncio.sleep(0.05)
                await run(binary, Path(tmp), f"http://{HOST}:{port}")
        finally:
            server.should_exit = True
            await serving


if __name__ == "__main__":
    asyncio.run(main())
