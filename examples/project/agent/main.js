const agent = Agent.builder().setModel("assistant").build();
const request = Task.builder()
    .setMessage("How many minutes are in two hours? Reply with digits only.")
    .setLimits({maxSteps: 1, timeoutMs: 30000})
    .build();

const task = agent.tasks.create(request);
agent.run(task);
await task.wait();
if (task.status !== "completed") {
    throw Error(task.error?.code ?? task.status);
}
await agent.dispose();
const answer = task.result.message.content.trim();
if (answer !== "120") throw Error("Unexpected duration");
console.log("Minutes", answer);
