const migrations = Volume.get("migrations");
const sql = await migrations.list({ filter: f => f.path.endsWith(".sql") });
if (sql.length !== 1 || sql[0].path !== "migrations/00_init.sql") throw Error("recursive list");
if (!(await sql[0].readText()).startsWith("DEFINE TABLE IF NOT EXISTS vehicle")) throw Error("SQL text");
if ((await migrations.list({ filter: () => false })).length) throw Error("empty selection");
try {
    await migrations.list({ filter() { throw Error("filter error"); } });
    throw Error("swallowed exception");
} catch (e) {
    if (e.message !== "filter error") throw e;
}

const source = Volume.get("source");
const file = source.get("grid.jpg");
const bytes = await file.read();
if (!(bytes instanceof Uint8Array)) throw Error("binary type");
console.log("JPEG", bytes.length, bytes.reduce((sum, byte) => sum + byte, 0));
bytes[0] = 0;
if ((await file.read())[0] !== 255) throw Error("shared mutable bytes");

const missing = source.get("absent.jpg");
for (const read of [() => missing.read(), () => file.readText()]) {
    const promise = read();
    if (!(promise instanceof Promise)) throw Error("expected promise");
    if (await promise.then(() => true, () => false)) throw Error("expected read failure");
}
try {
    source.get("../outside");
    throw Error("accepted invalid path");
} catch (e) {
    if (!(e instanceof TypeError)) throw e;
}
