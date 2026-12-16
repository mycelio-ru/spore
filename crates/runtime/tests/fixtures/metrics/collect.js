const r = Metric.get("va");
const second = Metric.get("second");
const opts = {help:"Observed number"};
function check(value, message) { if (!value) throw Error(message); }
function fails(fn) {
    try { fn(); } catch { return; }
    throw Error("expected exception");
}
async function rejects(fn) {
    try { await fn(); } catch { return; }
    throw Error("expected rejection");
}
const pulling = r.pullingGauge("temperature", {...opts, constLabels:{unit:"C"}}, () => 21.5);
const [desc] = pulling.describe();
check(desc.name === "temperature" && desc.constLabels.unit === "C", "descriptor");
fails(() => r.pullingGauge("temperature", {...opts, constLabels:{unit:"C"}}, () => 0));
fails(() => r.gauge("temperature", {...opts, constLabels:{unit:"C"}}));
second.register(pulling); fails(() => second.register(pulling));
const [t] = await pulling.collect();
check(t.metrics[0].value === 21.5 && t.metrics[0].labels.unit === "C", "direct collect");
check((await second.gather()).some(f => f.name === "test_temperature" && f.metrics[0].labels.board === "orin"), "registry options");
second.unregister(pulling); fails(() => second.unregister(pulling));
check(!(await second.gather()).some(f => f.name === "test_temperature"), "unregistered");
second.register(pulling);

const reference = (await r.gather()).filter(f => f.name === "reference_seconds");
check(Metric.encode(reference,"text") === Instance.getVar("reference_text"), "native text parity");
if (Metric.capabilities().protobuf) {
    await Volume.get("out").get("native.pb").write(Metric.encode(reference,"protobuf"));
}

const types = ["counter","gauge","histogram","summary","untyped"];
const samples = [
    {value:9007199254740993n},{value:-2.5},
    {sum:7,count:3n,buckets:[{upperBound:2,cumulativeCount:2n}]},
    {sum:7,count:3n,quantiles:[{quantile:0.5,value:2}]},{value:12}
];
const collector = r.collector({
    descriptors:types.map(type => ({name:"probe_"+type,help:type,labelNames:["source"]})),
    collect() {
        return types.map((type,i) => ({
            name:"probe_"+type,help:type,type,
            metrics:[{...samples[i],labels:{source:"probe"},timestampMs:1234567890123n}]
        }));
    }
});
const f = await collector.collect();
check(f[0].metrics[0].value === samples[0].value && f[4].metrics[0].timestampMs === 1234567890123n, "exact snapshots");
const text = Metric.encode(f,"text");
check(text.includes("# TYPE probe_untyped untyped\n") && text.includes('probe_untyped{source="probe"} 12 1234567890123\n'), "untyped text");
check(text.includes('probe_histogram_bucket{source="probe",le="+Inf"} 3') && text.includes('probe_summary{source="probe",quantile="0.5"} 2'), "compound text");
check(Metric.contentType("text").startsWith("text/plain"),"content type");
if (Metric.capabilities().protobuf) {
    const bytes=Metric.encode(f,"protobuf");
    check(bytes instanceof Uint8Array && Metric.contentType("protobuf").includes("delimited"), "protobuf result");
    await Volume.get("out").get("families.pb").write(bytes);
} else {
    fails(() => Metric.encode(f,"protobuf")); fails(() => Metric.contentType("protobuf"));
}
fails(() => Metric.encode([{...f[2],metrics:[{...samples[2],count:-1}]}],"text"));
let recursive;
const bad = r.collector({
    descriptors:[{name:"broken",help:"broken"}],
    collect() { recursive = r.gather(); return [{...f[0],name:"undeclared"}]; }
});
await rejects(() => bad.collect());
await rejects(() => recursive);
await rejects(() => r.gather());
r.unregister(bad);
check((await r.gather()).some(f => f.name === "probe_summary"),"recovery");
const proc = Metric.createRegistry();
if (Metric.capabilities().process) {
    fails(() => proc.process({namespace:"invalid space"}));
    proc.process({namespace:"worker"});
    check((await proc.gather()).some(f => f.name === "worker_process_threads"), "native process collector");
} else { fails(() => proc.process()); }
