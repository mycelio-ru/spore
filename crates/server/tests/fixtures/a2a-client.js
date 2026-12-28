const agent = Agent.get("warehouse");
const task = agent.tasks.create(Task.builder().setMessage("stock").build());
agent.run(task);
await task.wait();
const question = task.events.find().at(-1).data;
if (task.status !== "inputRequired" || question.question !== "Where?" || !task.remoteId) {
    throw Error("missing question");
}
const remote = task.remoteId;
await task.send({ message: "east", callId: question.callId });
await task.wait();
if (task.status !== "completed" || task.remoteId !== remote || task.result.message.content !== "stock: east") {
    throw Error("wrong result");
}
const report = task.artifacts.get("answer.txt");
if (report.version !== 0 || report.taskId !== task.id || await report.text() !== "stock: east") {
    throw Error("missing remote artifact");
}
const pending = agent.run(agent.tasks.create(Task.builder().setMessage("stock").build()));
await pending.wait();
if (pending.status !== "inputRequired" || !pending.events.find({filter: e => e.type === "a2aStatus"}).length) {
    throw Error("missing remote status");
}
await pending.cancel();
if (pending.status !== "canceled" || pending.cancelStatus !== "confirmed") {
    throw Error("unconfirmed remote cancellation");
}
const context = agent.contexts.create(Context.builder().build());
const items = await context.artifacts.create(Artifact.builder().setName("items.json")
    .setData({qty: 17}).build());
const upload = agent.run(agent.tasks.create(Task.builder().setMessage("read file").setArtifacts([items], agent).build()));
await upload.wait();
if (upload.status !== "completed" || upload.result.message.content !== "read 17" ||
    upload.artifacts.find().length !== 1 || JSON.stringify(upload.events.find()).includes("items.json")) {
    throw Error("wrong uploaded artifact result");
}
const exported = agent.run(agent.tasks.create(Task.builder().setMessage("export").build()));
await exported.wait();
if (exported.status !== "completed" || exported.result.message.content !== "ready" ||
    exported.artifacts.find().length !== 3 ||
    (await exported.artifacts.get("report.json").json()).row !== "x".repeat(4096) ||
    JSON.stringify(exported.events.find()).includes("ticket=") ||
    (await exported.artifacts.get("items.json").json()).qty !== 17) {
    throw Error("wrong published artifact");
}
const limited = agent.run(agent.tasks.create(Task.builder().setMessage("export")
    .setLimits({maxArtifactBytes: 1024}).build()));
await limited.wait();
if (limited.error?.code !== "STORAGE_LIMIT" || limited.artifacts.find().length !== 0) {
    throw Error("partial publication after oversized download");
}
await Channel.get("done").send(Message.builder().build());
