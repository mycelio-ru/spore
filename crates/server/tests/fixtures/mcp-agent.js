const agent = Agent.get("assistant");
if (agent.tools.join(",") !== "lookup") throw Error("wrong visible tools");
const task = agent.run(agent.tasks.create(Task.builder().setMessage("check").build()));
await task.wait();
if (task.status !== "completed" || task.result.message.content !== "ok") throw Error("failed run");
const lookup = Tool.get("lookup");
if ((await lookup.definition()).description !== "Remote lookup") throw Error("missing description");
try {
    await lookup.call({value: "lost"});
    throw Error("wrong response id accepted");
} catch (e) {
    if (e.code !== "UNKNOWN_TOOL_RESULT") throw e;
}
try {
    await lookup.call({value: "invalid"});
    throw Error("wrong output schema accepted");
} catch (e) {
    if (e.code !== "TOOL_EXECUTION_FAILED") throw e;
}
await Channel.get("done").send(Message.builder().build());
