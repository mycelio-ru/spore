const r = Metric.get("va");
const role = Instance.getVar("role");
const define = () => r.pullingGauge("owned", {help:"Owned series"}, () => 11);
if (role === "first") {
    define();
    r.intGauge("owner_ready", {help:"Owner registered"}).set(1);
    await Channel.get("hold").recv();
} else if (role === "contender") {
    let rejected = false;
    try { define(); } catch { rejected = true; }
    if (!rejected) throw Error("duplicate owner accepted");
    if (!(await r.gather()).some(f => f.name === "owned" && f.metrics[0].value === 11))
        throw Error("cross-instance read");
} else {
    const owner = define();
    if ((await owner.collect())[0].metrics[0].value !== 11) throw Error("replacement owner");
}
