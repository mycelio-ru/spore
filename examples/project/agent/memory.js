const key = "support-hours";
const task = (agent, text) => Agent.get(agent).tasks.create(
    Task.builder().setMessage(text).build()
);

if (!Memory.get("team").entries.find({key}).length) {
    const setup = task("support", "Save the support hours");
    const entry = MemoryEntry.builder().setKey(key).setContent("09:00-17:00 UTC").build();
    await setup.memory.get("team").entries.create(entry);
    console.log("Saved", setup.contextId);
    await setup.cancel();
} else {
    const next = task("dispatcher", "When is support available?");
    const [hours] = next.memory.get("team").entries.find({key});
    console.log("Recalled", next.contextId, hours.content);
    await next.cancel();
}
