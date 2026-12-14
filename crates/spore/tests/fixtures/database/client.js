function check(ok, message) {
    if (!ok) throw Error(message)
}

async function rejects(promise, name) {
    try {
        await promise
    } catch (error) {
        return error
    }
    throw Error("expected rejection for " + name)
}

const db = Database.get("test")
try {
    Database.get("missing")
    throw Error("missing db accepted")
} catch (error) {
    check(error instanceof ReferenceError, "missing ID error type")
}
const root = {user: "root", pass: Instance.getVar("password")}
const selectedDb = {namespace: "spore_tests", database: Instance.getVar("database")}
const port = Instance.getVar("port")
const login = await db.signin(root)
await db.use(selectedDb)
await db.query("DEFINE TABLE pending; DEFINE TABLE absent; DEFINE TABLE temporary")
await db.health()
check(typeof await db.version() === "string", "version")
await db.set("marker", 42)
const child = await db.forkSession()
await child.set("marker", 7)
check((await db.query("RETURN $marker"))[0] === 42, "fork changed parent")
await child.unset("marker")
check((await child.query("RETURN $marker"))[0] === undefined, "unset")
await child.close()
const alias = Database.get("test")
await alias.close()
const other = Database.get("other")
await other.authenticate(login)
const write = db.create(DatabaseValue.recordId("private_table", "saved"))
await other.use({namespace: "spore_tests", database: Instance.getVar("database") + "_other"})
await other.create("private_table").content({name: "other"})
check((await write.content({name: "first"})).name === "first", "bound builder")
check((await other.select("private_table"))[0].name === "other", "isolated named databases")

const id = DatabaseValue.recordId("sample", "alpha")
const beta = DatabaseValue.recordId("sample", "beta")
const bytes = new Uint8Array([0, 192, 255, 0])
const content = {payload: bytes.subarray(1, 3), nested: [true, null]}
const inserted = db.create(id).content(content)
bytes.fill(0)
const row = await inserted
check(row.id === "sample:alpha" && row.payload.toUint8Array().join() === "192,255", "snapshot")

const packed = Bytes.copyFrom(Uint8Array.from([0, 0, 128, 63, 0, 0, 0, 64]))
const params = {v: db.vector(packed, {dtype: "float32", byteOrder: "little"})}
check((await db.query("RETURN $v", params))[0].join() === "1,2", "vector")
const tensor = Tensor.fromTypedArray(Float32Array.from([1, 2]), [2])
await db.query("DEFINE TABLE vectors; DEFINE FIELD v ON vectors TYPE array<float, 2>; DEFINE INDEX nearest ON vectors FIELDS v HNSW DIMENSION 2 DIST EUCLIDEAN TYPE F64")
await db.create(DatabaseValue.recordId("vectors", "first")).content({v: tensor})
for (const v of [tensor, params.v, new Float64Array([1, 2])]) {
    const [nearest] = await db.query("SELECT VALUE id FROM vectors WHERE v <|1,40|> $v", {v})
    check(nearest[0] === "vectors:first", "native HNSW lookup")
}

const [typed] = await db.queryTyped("RETURN $id", {id})
check(typed.toString() === "sample:alpha" && (await db.select(typed)).id === row.id, "typed ID")
check((await db.update(id).merge({x: 1})).x === 1, "update")
check((await db.upsert(beta).content({x: 2})).x === 2, "upsert")
check((await db.insert("sample").content([{x: 3}, {x: 4}])).length === 2, "batch")

const range = DatabaseValue.recordRange("sample", "alpha", "beta", {endInclusive: true})
check((await db.select(range)).some(r => r.id === row.id), "range")
const missing = DatabaseValue.recordId("sample", "missing")
check(await db.select(missing) === undefined, "missing ID")
const raw = await db.selectRaw(id)
check(raw.opt().id.toString() === row.id && raw.vec().length === 1, "raw ID")
const batch = await db.selectRaw("sample")
check(batch.get().length === 4 && batch.arrayLength() === 4, "raw array")
check((await db.update(id).patch([{op: "replace", path: "/x", value: 5}])).x === 5, "patch")

const edge = await db.insert("edge").relation({in: id, out: beta})
check((Array.isArray(edge) ? edge[0] : edge).out === "sample:beta", "edge insert")
check((await db.relate(id, "knows", beta, {x: 3})).x === 3, "relate")
check((await db.create("empty").execute()).id.startsWith("empty:"), "empty create")
await db.query("DEFINE FUNCTION fn::twice($arg: int) { RETURN $arg * 2; }")
check(await db.run("fn::twice", [3]) === 6, "function")

const stats = await db.queryStats("RETURN 1; THROW 'sample error'")
check(stats[0].value === 1 && typeof stats[1].error === "string", "statement stats")
const values = (await db.queryTyped("RETURN [9223372036854775807, 1.5dec, d'2025-01-01T00:00:00Z', 1.0f]"))[0]
check(values[0] === 9223372036854775807n && (await db.query("RETURN $v = [9223372036854775807, 1.5dec, d'2025-01-01T00:00:00Z', 1.0f]", {v: values}))[0], "typed values")

const readonly = await db.beginTransaction({readOnly: true, maxStalenessMs: 0, strict: true})
check(typeof (await readonly.snapshot()).stale === "boolean", "read-only snapshot")
await rejects(readonly.create("sample").execute(), "read-only write")
await readonly.cancel()

const tx = await db.beginTransaction({isolation: "snapshot"})
await tx.create("pending").content({x: 1})
const outside = tx.client()
check((await outside.select("pending")).length === 0, "client read uncommitted row")
await outside.set("outside", 9)
const finished = await tx.cancel()
check((await finished.query("RETURN $outside"))[0] === 9, "original client after cancel")
await rejects(tx.select("pending"), "closed transaction")
check((await db.select("pending")).length === 0, "rollback")

const changes = await db.beginTransaction()
const tempId = DatabaseValue.recordId("temporary", "tx")
await changes.create(tempId).execute()
await changes.update(tempId).content({x: 1})
await changes.upsert(tempId).patch([{op: "add", path: "/y", value: 2}])
check((await changes.select(tempId)).y === 2, "transaction read")
await changes.insert("temporary").content([{x: 2}, {x: 3}])
check((await changes.delete(tempId)).x === 1, "transaction delete")
check((await changes.queryStats("RETURN 1"))[0].value === 1, "transaction query stats")
await changes.cancel()
check((await db.select("temporary")).length === 0, "transactional CRUD rollback")

const committed = await db.beginTransaction()
await committed.create("pending").content({x: 2})
await committed.commit()
check((await db.select("pending")).length === 1, "commit")
check((await db.delete(id)).id === row.id, "delete")

const cycle = {}
cycle.self = cycle
check(await rejects(db.query("RETURN $cycle", {cycle}), "cycle") instanceof TypeError, "cycle error")
const results = await db.query("RETURN 1; SELECT * FROM absent; RETURN NONE; RETURN NULL")
check(results.length === 4 && results[0] === 1 && results[1].length === 0 && results[2] === undefined && results[3] === null, "results")
const failed = await rejects(db.query("RETURN 1; THROW 'second'"), "second statement")
check(String(failed).includes("statement 1"), "statement index")

await db.query("DEFINE API '/contract' FOR post THEN { RETURN { status: 201, body: $request.body }; };")
const reply = await db.api().post("/contract", {body: {n: 7}})
check(reply.status === 201 && reply.body.n === 7, "api response")
const apiTx = await db.beginTransaction()
check((await apiTx.api().post("/contract", {body: {x: 4}})).body.x === 4, "transaction API")
await apiTx.cancel()

const stream = await db.queryStream("SELECT VALUE x FROM sample ORDER BY x")
let last = ""
let count = 0
for await (const item of stream) {
    last = item.type
    if (last === "row") count++
}
check(last === "end" && count === 3, "stream results")

const sub = await db.live("pending")
await Channel.get("ready").send(Message.builder().build())
const event = await sub.next()
check(event.value.action === "CREATE" && event.value.data.x === 3, "live event")
await sub.return()
check((await sub.next()).done, "subscription did not close")

const filtered = await db.liveQuery("LIVE SELECT * FROM sample WHERE x = $x", {x: 22}, 0)
await db.update(beta).merge({x: 22})
check((await filtered.next()).value.data.x === 22, "filtered live query")
const waiting = filtered.next()
await filtered.kill()
check((await waiting).done, "cancel pending next")
const ranged = await db.live(range)
await db.update(beta).merge({x: 23})
check((await ranged.next()).value.data.x === 23, "live range")
await ranged.close()

const all = await db.liveQuery("LIVE SELECT * FROM sample; LIVE SELECT * FROM pending")
await db.update(beta).merge({x: 24})
await db.create("pending").content({x: 25})
const events = [(await all.next()).value, (await all.next()).value]
check(events[0].queryId !== events[1].queryId, "subscriptions from both statements")
await all.close()

const http = await Database.connect("http://127.0.0.1:" + port, selectedDb)
await http.signin(root)
await db.create(id).content({payload: Uint8Array.from([0, 255, 7])})
await db.relate(id, "knows", beta, {x: 4})
const file = Volume.get("backup").get("backup.surql")
await http.export(file, {
    tables: ["pending", "sample", "knows"], records: true, databaseDefinition: false, users: false, accesses: false,
    params: false, functions: false, analyzers: false, apis: false, buckets: false, modules: false,
    configs: false, sequences: false, versions: false,
})
check((await file.readText()).includes("pending"), "export")
await http.use({namespace: "spore_tests", database: Instance.getVar("database")+"_restored"})
await http.import(file)
check((await http.select("pending")).length === 3, "restored records")
const restored = await http.select(id)
check(restored?.payload?.toUint8Array().join() === "0,255,7", "restored binary")
check((await http.select("knows")).some(edge => edge.out === beta.toString()), "restored edge")
await rejects(http.live("pending"), "HTTP live subscription")

const socket = Database.init()
const ready = socket.waitFor("connection")
await socket.connect("ws://127.0.0.1:" + port, {
    capacity: 16,
    websocket: {readBufferSize: 65536, writeBufferSize: 65536, maxWriteBufferSize: 131072, maxMessageSize: 1048576},
})
await ready

await socket.signin(root)
const selected = await socket.use(selectedDb)
await socket.waitFor("database")
check(selected.namespace === "spore_tests" && selected.database === Instance.getVar("database"), "selected database")
await socket.useDefaults()
await socket.use(selectedDb)
await socket.query(`DEFINE ACCESS contract ON DATABASE TYPE RECORD
    SIGNUP (CREATE member SET name = $name)
    SIGNIN (SELECT * FROM member WHERE name = $name)
    WITH REFRESH DURATION FOR SESSION 1d FOR TOKEN 1h`)
const record = {ns: "spore_tests", db: Instance.getVar("database"), ac: "contract", name: "tester"}
const guest = await socket.forkSession()
const signup = await guest.signup(record)
check(typeof signup.refresh === "string", "record signup refresh token")
const refreshed = await guest.refresh(signup)
check(typeof refreshed.access === "string", "record token refresh")
await guest.invalidate(refreshed)
await guest.signin(record)
await guest.invalidate()
const bad = await rejects(guest.signin({user: "root", pass: "redaction-test-secret"}), "bad credentials")
check(!String(bad).includes("redaction-test-secret"), "secret in diagnostics")
await socket.query("DEFINE USER IF NOT EXISTS test_ns ON NAMESPACE PASSWORD 'ns-test' ROLES VIEWER; DEFINE USER test_db ON DATABASE PASSWORD 'db-test' ROLES VIEWER")
await guest.signin({ns: "spore_tests", user: "test_ns", pass: "ns-test"})
await guest.signin({ns: "spore_tests", db: Instance.getVar("database"), user: "test_db", pass: "db-test"})
await guest.close()
await socket.close()
await rejects(socket.health(), "closed client")

await db.query("DEFINE API '/v/item' FOR get THEN { RETURN { status: 200, body: {tenant:$request.headers['x-tenant'], page:$request.query.page} }; };")
const api = db.api("/v", {"x-tenant": "test"})
const body = await api.invoke("GET", "item", {query: {page: "2"}, valueOnly: true})
check(body.tenant === "test" && body.page === "2", "API prefix/header/query")
for (const verb of ["get", "put", "patch", "delete", "trace"]) {
    await db.query("DEFINE API '/v/" + verb + "' FOR " + verb + " THEN { RETURN { status: 200, body: 'ok' }; };")
    check((await api[verb](verb)).body === "ok", "API " + verb)
}
check((await api.get("missing")).status === 404, "API missing route")
await rejects(api.get("missing", {valueOnly: true}), "API value status")

const chunks = await http.exportStream({tables: ["pending"]})
let size = 0
for await (const chunk of chunks) size += chunk.byteLength
check(size > 0, "dump stream")
await rejects(http.export(Volume.get("readonly").get("forbidden.surql")), "readonly export")
await rejects(http.exportStream({versions: true}), "exporting historical versions")
const originalDump = await file.readText()
await rejects(db.export(file), "WS export")
check(await file.readText() === originalDump, "failed export changed destination")
await rejects(db.import(file), "WS import")
await http.close()

console.log("database contract completed")
