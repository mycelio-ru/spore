const migrations = Volume.get("migrations");
if (!(migrations instanceof Volume) || Volume.find !== undefined) throw Error("expected Volume instance methods");
try {
    Volume.get("unknown");
    throw Error("accepted unknown volume");
} catch (e) {
    if (!(e instanceof ReferenceError)) throw e;
}
const sql = migrations.find({ filter: f => f.path.endsWith(".sql") });
if (!Array.isArray(sql) || sql.length !== 1 || sql[0].path !== "migrations/00_init.sql") throw Error("recursive find");
if (!(await sql[0].readText()).startsWith("DEFINE TABLE IF NOT EXISTS vehicle")) throw Error("SQL text");
if (migrations.find({ filter: () => false }).length) throw Error("empty selection");
try {
    migrations.find({ filter() { throw Error("filter error"); } });
    throw Error("swallowed exception");
} catch (e) {
    if (e.message !== "filter error") throw e;
}

const source = Volume.get("source");
const file = source.get("grid.jpg");
const header = await file.read({ offset: 0, size: 16 });
console.log("JPEG header", JSON.stringify(Array.from(header)));
const bytes = await file.read();
if (!(bytes instanceof Uint8Array)) throw Error("binary type");
console.log("JPEG", bytes.length, bytes.reduce((sum, byte) => sum + byte, 0));
for (const [options, expected] of [
    [{}, bytes],
    [{ size: 2 }, bytes.subarray(0, 2)],
    [{ offset: 2 }, bytes.subarray(2)],
    [{ offset: 1, size: 3 }, bytes.subarray(1, 4)],
    [{ size: Number.MAX_SAFE_INTEGER }, bytes],
    [{ offset: Number.MAX_SAFE_INTEGER }, bytes.subarray(bytes.length)],
]) {
    const actual = await file.read(options);
    if (!(actual instanceof Uint8Array) || actual.length !== expected.length ||
        !actual.every((byte, i) => byte === expected[i])) throw Error("incorrect byte range");
}
for (const key of ["offset", "size"]) {
    for (const value of ["2", 0.5, -1, Number.MAX_SAFE_INTEGER + 1, NaN, Infinity, null]) {
        const pending = file.read({ [key]: value });
        if (!(pending instanceof Promise) || await pending.then(() => true, () => false)) {
            throw Error("accepted invalid " + key);
        }
    }
}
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
