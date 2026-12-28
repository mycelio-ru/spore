const echo = Tool.get("lookup");
const [a, b] = await Promise.all([echo.definition(), echo.definition()]);
if (a === b || a.name !== "lookup" || a.description !== "Local override" ||
    b.inputSchema.required[0] !== "value") throw Error("wrong contract");
a.inputSchema.required = [];
async function expectCode(promise, code) {
    try { await promise; }
    catch (e) { if (e.code === code) return; throw e; }
    throw Error("expected " + code);
}
await expectCode(echo.call({}), "TOOL_INVALID_ARGUMENTS");
await expectCode(echo.call({value: "fail"}), "TOOL_EXECUTION_FAILED");
await expectCode(Tool.get("absent").call({}), "TOOL_UNAVAILABLE");
await expectCode(Tool.get("denied").call({}), "TOOL_ACCESS_DENIED");
if ((await echo.call({value: "hello"})).value !== "hello") throw Error("echo failed");
if (await Tool.get("next").call({}) !== 3) throw Error("wrong counter");
await Channel.get("done").send(Message.builder().build());
