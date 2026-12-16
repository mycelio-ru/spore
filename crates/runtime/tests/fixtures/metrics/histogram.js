const r = Metric.get("va");
const opts = {help: "Test metric"};
function check(ok, message) { if (!ok) throw Error(message); }
function fails(fn, type = Error) {
    try { fn(); } catch (e) { if (e instanceof type) return; throw e; }
    throw Error("expected exception");
}

const bounds = Metric.linearBuckets(-1, 2, 3);
check(String(bounds) === "-1,1,3", "linear bounds");
check(String(Metric.exponentialBuckets(0.5, 2, 3)) === "0.5,1,2", "exponential bounds");
check(Metric.defaultBuckets().length > 1, "default bounds");
fails(() => Metric.linearBuckets(0, 0, 3), RangeError);
fails(() => Metric.linearBuckets(0, Infinity, 1), RangeError);
fails(() => Metric.linearBuckets(0, 1, 1.5), RangeError);
fails(() => Metric.exponentialBuckets(1, 2, 2 ** 32), RangeError);
fails(() => Metric.exponentialBuckets(1, 1, 3), RangeError);
fails(() => Metric.exponentialBuckets(1e308, 2, 3), RangeError);
fails(() => r.histogram("bad", {...opts, labelNames: ["le"]}));
fails(() => r.histogram("bad", {...opts, constLabels: {le: "1"}}));
fails(() => r.histogram("bad", {...opts, buckets: [1, 1]}), RangeError);
const histogram = r.histogram("sizes", {...opts, buckets: bounds});
const h = histogram.local();
for (const n of [-1, 1, 2, 4]) h.observe(n);
check(h.getSampleCount() === 4n && h.getSampleSum() === 6 && histogram.getSampleCount() === 0n, "buffered samples");
h.flush(); h.flush();
check(histogram.getSampleCount() === 4n && histogram.getSampleSum() === 6, "published samples");
check(String(histogram.snapshot().buckets.map(b => b.cumulativeCount)) === "1,2,3", "inclusive buckets");
h.observe(10); h.clear(); check(h.getSampleCount() === 0n && h.getSampleSum() === 0, "clear");

const d = r.histogram("durations", opts);
const dl = d.local();
for (const m of [d, dl]) {
    const start = m.getSampleCount();
    const t = m.startTimer();
    const elapsed = t.stop();
    check(elapsed >= 0 && m.getSampleSum() === elapsed, "timer seconds");
    fails(() => t.discard());
    const discarded = m.startTimer();
    check(discarded.discard() >= 0, "discard seconds");
    fails(() => discarded.stop());
    const obj = {};
    check(m.time(() => obj) === obj, "sync return identity");
    try { m.time(() => { throw obj; }); throw Error("expected throw"); }
    catch (e) { check(e === obj, "sync throw identity"); }
    let complete;
    const pending = m.time(() => new Promise(resolve => { complete = resolve; }));
    check(m.getSampleCount() === start + 3n, "pending promise");
    complete(obj);
    check(await pending === obj, "async return identity");
    try { await m.time(async () => { throw obj; }); throw Error("expected rejection"); }
    catch (e) { check(e === obj, "async rejection identity"); }
    check(m.getSampleCount() === start + 5n, "recorded once");
    m.startTimer();
    m.time(() => new Promise(() => {}));
}
check(d.getSampleCount() === 5n, "local timers remain buffered");
dl.flush();
check(d.getSampleCount() === 10n, "local timer flush");
const coarse = Instance.getVar("coarse");
check(Metric.capabilities().coarseTimer === coarse, "coarse capability");
if (coarse) {
    check(d.startTimer({coarse:true}).stop() >= 0, "coarse clock");
    check(await dl.time(async () => 11, {coarse:true}) === 11, "coarse local");
} else {
    fails(() => d.startTimer({coarse:true}));
    fails(() => dl.time(() => 11, {coarse:true}));
}
fails(() => d.startTimer({coarse:1}), TypeError);

const c = r.intCounter("buffered_total", opts);
const l = c.local();
l.incBy(5); l.reset(); l.inc(); l.incBy(2n);
check(c.get() === 0n && l.get() === 3n, "before flush");
l.flush(); l.flush();
check(c.get() === 3n && l.get() === 0n, "double flush");
l.incBy(4);
const float = r.counter("fraction_total", opts).local();
float.incBy(0.5); fails(() => float.incBy(-0.5), RangeError);
check(float.get() === 0.5, "float local counter");
const signed = r.counter("signed_buffer_total", {...opts, valueType:"i64"}).local();
signed.incBy((1n << 63n) - 1n); fails(() => signed.inc(), RangeError);
signed.reset();
const vector = r.intCounter("rows_total", {...opts, labelNames:["row"]});
const v = vector.local();
v.labels(["one"]).inc();
v.labels({row:"two"}).incBy(2);
v.flush(); v.flush();
check(vector.labels(["one"]).get() === 1n && vector.labels(["two"]).get() === 2n, "vector flush");
v.remove(["one"]);
check(vector.labels(["one"]).get() === 0n, "vector remove");
const histVec = r.histogram("sizes_by_row", {...opts, labelNames:["row"]});
const hv = histVec.local();
hv.labels(["one"]).observe(2);
histVec.remove(["one"]);
hv.labels(["one"]).observe(3); hv.flush();
check(histVec.labels(["one"]).getSampleSum() === 3, "new local series after global remove");
const auto = c.local({flushIntervalMs:1});
fails(() => c.local({flushIntervalMs:0}), RangeError);
const autoHist = histogram.local({flushIntervalMs:1});
const after = Date.now() + 10;
while (Date.now() < after) {}
auto.inc(); autoHist.observe(2);
check(auto.get() === 0n && c.get() === 4n && histogram.getSampleCount() === 5n, "flush on next update");

h.observe(7);
r.intGauge("probe_ready", opts).set(1);
switch (Instance.getVar("exit")) {
    case "stop": await Channel.get("hold").recv(); break;
    case "error": throw Error("intentional probe failure");
}
