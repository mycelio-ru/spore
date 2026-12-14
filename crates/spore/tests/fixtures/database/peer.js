const db = Database.get("test")
const volume = Volume.get("backup")
if (volume.find({filter: file => file.path === "peer-restart"}).length) {
    if ((await db.query("RETURN $marker"))[0] !== 42) throw Error("restart lost named session")
    const [rows] = await db.query("SELECT * FROM pending WHERE x = 4")
    if (rows.length) throw Error("failed instance committed a pending write")
    console.log("database peer restarted")
} else {
    await Channel.get("ready").recv()
    if ((await db.query("RETURN $marker"))[0] !== 42) throw Error("named session is not shared")
    await db.create("pending").content({x: 3})
    const subscription = await db.live("pending")
    const tx = await db.beginTransaction()
    await tx.create("pending").content({x: 4})
    await volume.get("peer-restart").write(Uint8Array.from([1]))
    throw Error("restart with an open subscription and transaction")
}
