import { transcribe } from "./lib/speech.js";
import { synthesize } from "./lib/voice.js";

const recordings = Channel.get("recordings");
const replies = Channel.get("replies");
const archive = Volume.get("archive");
const agent = Agent.get("radio-helper");
const search = agent.tools.includes("web_search");
const context = agent.contexts.create(Context.builder().build());
const fallback = "не могу ответить повторите позже";
const toolText = /\b(?:web_search|tavily_search)\s*[({:]|<tool_call\b|\b(?:query|tool_calls?)["']?\s*[:=]/i;
// Match speech to the cue tones after the NFM bandpass and soft limiter.
const voicePeak = 0.675;
let current;
let lastSearch;

function file(turn, name) {
    return archive.get(context.id + "/" + turn.log.id + "/" + name);
}

async function save(turn, status) {
    turn.log.status = status;
    await file(turn, "record.json").write(Codec.marshal(turn.log).toUint8Array());
}

function response(turn) {
    return Message.builder().setField("id", Codec.marshal(turn.log.id));
}

function createTask(turn, message) {
    turn.task = context.tasks.create(Task.builder().setMessage(message)
        .setTools(search ? ["web_search"] : [])
        .setMetadata({recording: turn.log.id}).build());
    return turn.task;
}

async function runTask(task, deadline) {
    agent.run(task);
    await task.wait({timeout: Math.max(1, deadline - Date.now())});
    return task.status === "completed" ? task.result : null;
}

async function answer(turn, bytes) {
    const log = turn.log;
    await file(turn, "input.f32").write(bytes);
    log.text = await transcribe(new Float32Array(bytes.buffer));
    if (current !== turn || !log.text) return;
    await replies.send(response(turn).setField("ack", Codec.marshal(true)).build());
    if (current !== turn) return;

    const fact = /^запомни\s+(.+)$/.exec(log.text);
    let task = createTask(turn, log.text);
    log.taskId = task.id;
    if (fact) {
        const entry = MemoryEntry.builder().setContent(fact[1])
            .setMessageId(task.messages.find()[0].id).build();
        await task.memory.get("radio").entries.create(entry);
        log.saved = true;
    }
    await save(turn, "processing");
    if (current !== turn) return;
    const started = Date.now();
    const deadline = started + 15000;
    let reply;
    try {
        reply = await runTask(task, deadline);
        if (current !== turn) return;
        // Ask the agent to make a native call. Never execute its printed arguments.
        if (search && reply && (toolText.test(reply.message.content) || lastSearch === log.text) &&
            !task.usage.toolCalls && Date.now() < deadline) {
            task = createTask(turn, "Выполни новый поиск через вызов функции web_search. " +
                "Дождись результата и ответь по нему на вопрос: " + log.text);
            log.retryTaskId = task.id;
            reply = await runTask(task, deadline);
        }
    } catch (error) {
        if (error.code !== "TASK_WAIT_TIMEOUT") throw error;
        await task.cancel();
        log.error = error.code;
    } finally {
        log.agentMs = Date.now() - started;
    }
    if (current !== turn) return;
    if (search && task.usage.toolCalls) {
        const [event] = task.events.find({filter: e => e.type === "toolResult"});
        const result = event?.data.result;
        log.search = result?.error?.code || result?.code ||
            (result?.results?.length || result?.truncated ? "ok" : "failed");
    } else if (reply && !log.error && log.retryTaskId) {
        log.search = "NO_SEARCH_RESULT";
    }
    if (log.search && log.search !== "ok") {
        log.error = log.error || task.error?.code || log.search;
        log.spoken = log.search === "NO_SEARCH_RESULT" ? "не удалось проверить сведения" : "поиск сейчас недоступен";
    } else if (reply && !log.error) {
        log.answer = reply.message.content;
        log.spoken = reply.finishReason === "stop" && !toolText.test(log.answer) ? log.answer.trim() : "";
    } else {
        log.error = log.error || task.error?.code || task.status;
        log.spoken = fallback;
    }
    const synthesisStart = Date.now();
    let audio = log.spoken && await synthesize(log.spoken, voicePeak);
    if (!audio && current === turn && !log.error) {
        log.error = "UNSPEAKABLE_REPLY";
        log.spoken = fallback;
        audio = await synthesize(fallback, voicePeak);
    }
    if (!audio || current !== turn) return;
    log.synthesisMs = Date.now() - synthesisStart;
    log.voice = audio.voice;
    log.spoken = audio.spoken;
    const pcm = new Uint8Array(audio.pcm.buffer);
    await file(turn, "reply.f32").write(pcm);
    log.readyMs = Date.now() - log.timestamp;
    await save(turn, "ready");
    if (current !== turn) return;
    await replies.send(response(turn).setField("pcm", Bytes.copyFrom(pcm)).build());
    return true;
}

async function process(turn, bytes) {
    try {
        if (await answer(turn, bytes)) return;
    } catch (error) {
        turn.log.error = error.code || error.name;
        console.log("Radio processing error", turn.log.error);
        if (turn.task && current === turn) await turn.task.cancel();
    }
    if (current === turn) {
        await save(turn, "skipped");
        await replies.send(response(turn).build());
    }
}

while (Instance.isRunning()) {
    const message = await recordings.recv();
    const id = Codec.unmarshal(message.getField("id"));
    const status = message.getField("status");
    if (status) {
        if (current?.log.id !== id) continue;
        const turn = current;
        current = null;
        const state = Codec.unmarshal(status);
        if (state === "canceled" && turn.task) await turn.task.cancel();
        await turn.work;
        if (state === "sent") lastSearch = turn.log.search === "ok" ? turn.log.text : undefined;
        await save(turn, state);
        console.log("Radio", id, state, turn.log.error || "ok");
        continue;
    }
    // Keep consuming cancellation messages while ASR, the agent or TTS is waiting.
    const turn = {log: {contextId: context.id, id, timestamp: Date.now()}};
    current = turn;
    turn.work = process(turn, message.getField("pcm").toUint8Array());
}
