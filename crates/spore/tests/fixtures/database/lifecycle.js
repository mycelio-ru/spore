const db = Database.get("test")
await db.signin({user: "root", pass: Instance.getVar("password")})
const namespace = "spore_tests"
const database = Instance.getVar("database")
await db.use({namespace, database})
await db.query("DEFINE NAMESPACE IF NOT EXISTS spore_tests; DEFINE DATABASE IF NOT EXISTS " + database)
await db.query("DEFINE TABLE IF NOT EXISTS events")
if (Instance.getVar("verify")) {
    const [rows] = await db.query("SELECT VALUE label FROM events")
    if (rows.length !== 1 || rows[0] !== "confirmed") throw Error("unexpected transaction result")
    console.log("rollback verified")
} else {
    const first = await db.live("events")
    console.log("disconnect test socket")
    let disconnected = false
    try { await first.next() } catch { disconnected = true }
    if (!disconnected || !(await first.next()).done) throw Error("broken subscription stayed open")

    const cursor = await db.live("events")
    await db.create("events").content({label: "confirmed"})
    if ((await cursor.next()).value.data.label !== "confirmed") throw Error("new subscription failed")
    const tx = await db.beginTransaction()
    await tx.create("events").content({label: "uncommitted"})
    console.log("waiting for stop")
    await cursor.next()
    throw Error("module continued after stop")
}
