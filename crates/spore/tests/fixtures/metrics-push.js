const va = Metric.get("va");
const system = Metric.get("system");
const anonymous = Metric.createRegistry();
const opts = {help:"Push probe"};
async function rejects(promise, diagnostic) {
    if (!(promise instanceof Promise)) throw Error("push must return a Promise");
    try { await promise; }
    catch (e) { if (String(e).includes(diagnostic)) return; throw e; }
    throw Error("expected push rejection");
}
const caps = Metric.capabilities();
if (Object.keys(caps).sort().join() !== "coarseTimer,process,protobuf,push")
    throw Error("incomplete capabilities");
if (!caps.push) {
    await rejects(va.push({job:"probe"}), "metrics-push");
    let unavailable = false;
    try { Metric.hostnameGroupingKey(); } catch (e) { unavailable = String(e).includes("metrics-push"); }
    if (!unavailable) throw Error("hostname capability");
} else if (!Instance.getVar("configured")) {
    await rejects(va.push({job:"probe"}), "system.metrics.push");
} else {
    if (!caps.protobuf || !Metric.hostnameGroupingKey().instance) throw Error("missing push capability");
    const count = va.intCounter("observations_total", opts);
    count.incBy(2);
    system.intCounter("observations_total", opts).inc();
    let reads = 0;
    const gauge = va.pullingGauge("latest", opts, () => { reads++; return 3; });
    await system.push({job:"probe"});
    await va.push({job:"probe"});
    const before = reads;
    const pending = va.push({job:"probe", mode:"add", collectors:[gauge, count]});
    if (reads !== before) throw Error("collector ran before push returned");
    await pending;
    if (reads !== before + 1) throw Error("selected collector was not read once");
    const snapshot = await count.collect();
    await anonymous.push({job:"job/a", grouping:{empty:"", path:"/a?b#c", dots:"..", key:"Тест"}, families:snapshot});
    await rejects(va.push({job:"probe", grouping:{spore_registry:"override"}}), "reserved");
    await rejects(va.push({job:"probe", families:[{...snapshot[0], metrics:[{labels:{spore_registry:"wrong"},value:1}]}]}), "spore_registry");
    await rejects(va.push({job:"probe", grouping:{stream:"a"}, families:[{...snapshot[0], metrics:[{labels:{stream:"b"},value:1}]}]}), "stream");
    await rejects(va.push({job:"probe", collectors:[], families:[]}), "collectors or families");
    await rejects(va.push({job:"probe", collectors:[count,count]}),"duplicate");
    await rejects(va.push({job:"probe", mode:"delete"}),"mode");
    await rejects(va.push({job:""}),"nonempty");
    const bad = va.pullingGauge("broken", opts, () => { throw Error("probe failure"); });
    await rejects(va.push({job:"probe"}),"broken");
    await rejects(va.push({job:"probe",collectors:[bad]}),"probe failure");
    await va.push({job:"probe",mode:"add",collectors:[gauge]});
    va.unregister(bad);
    let nested;
    const recursive = va.pullingGauge("recursive", opts, () => {
        nested = va.push({job:"probe", collectors:[recursive]});
        return 1;
    });
    await recursive.collect();
    await rejects(nested, "recursive");
    va.unregister(recursive);
    await rejects(va.push({job:"refused", families:snapshot}),"HTTP 400");
    await rejects(va.push({job:"redirect", families:snapshot}),"HTTP 307");
    await rejects(va.push({job:"created", families:snapshot}),"HTTP 201");
}
