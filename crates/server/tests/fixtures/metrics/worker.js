const va = Metric.get("va");
const ops = Metric.get("operations");
const opts = {help: "Completed worker runs"};
const shared = va.intCounter("worker_runs_total", opts);
shared.inc();
if (ops.intCounter("worker_runs_total", opts).get() !== 0n) throw Error("registry isolation");

function assert(ok, message) {
    if (!ok) throw Error(message);
}
function fails(fn, type = Error) {
    try { fn(); } catch (e) {
        assert(e instanceof type, String(e));
        return;
    }
    throw Error("operation unexpectedly succeeded");
}

if (shared.get() === 1n) {
    fails(() => Metric.get(5), TypeError);
    fails(() => Metric.get(), TypeError);
    fails(() => Metric.get("missing"), ReferenceError);
    fails(() => va.gauge("worker_runs_total", opts));
    fails(() => va.intCounter("worker_runs_total", {...opts, help: "other"}));
    fails(() => va.intCounter("worker_runs_total", {...opts, constLabels: {site: "a"}}));

    const extra = Metric.createRegistry({prefix: "extra", constLabels: {board: "test"}});
    extra.register(shared);
    fails(() => extra.register(shared));
    const [sample] = (await extra.gather()).find(f => f.name === "extra_worker_runs_total").metrics;
    assert(sample.value >= 1n && sample.labels.board === "test", "registered shared counter");
    extra.unregister(shared);
    fails(() => extra.unregister(shared));
    const other = extra.intCounter("worker_runs_total", opts);
    fails(() => extra.unregister(shared));
    assert(other.get() === 0n && shared.get() >= 1n, "old and new collector identity");

    const scope = Metric.createRegistry();
    const vector = scope.intCounter("packets_total", {help: "Packets", labelNames: ["host", "lane"]});
    const old = vector.labels(["ab", "c"]);
    old.incBy(9007199254740993n);
    assert(old.get() === 9007199254740993n, "exact integer");
    assert(old.snapshot().value === old.get(), "exact child snapshot");
    assert(vector.labels({lane: "c", host: "ab"}).get() === old.get(), "named labels");
    assert(vector.labels(["a","bc"]).get() === 0n, "complete label tuple");
    const family = (await scope.gather()).find(f => f.name === "packets_total");
    assert(family.metrics.some(m => m.value === old.get()), "exact registry snapshot");
    fails(() => vector.labels(["x"]));
    fails(() => vector.labels({host: "ab", extra: "c"}));
    fails(() => old.incBy(2 ** 53), RangeError);
    fails(() => old.incBy(1n << 64n), RangeError);
    fails(() => old.incBy(-1n), RangeError);
    fails(() => old.incBy("2"), TypeError);
    vector.remove({host: "ab", lane: "c"});
    assert(vector.labels(["ab","c"]).get() === 0n && old.get() > 0n, "old handle remains detached");
    vector.reset();
    assert(!(await scope.gather()).some(f => f.name === "packets_total"), "vector reset");
    fails(() => scope.register(old));

    const temperature = scope.gauge("temperature", {help: "T", constLabels: {zone: "east"}});
    scope.gauge("temperature", {help: "T", constLabels: {zone: "west"}}).set(1.25);
    fails(() => scope.counter("temperature", {help: "T", constLabels: {zone: "north"}}));
    assert((await scope.gather()).find(f => f.name === "temperature").metrics.length === 2, "constant labels");
    temperature.set(-1.5); temperature.inc(); temperature.sub(0.5);
    assert(temperature.get() === -1, "float gauge");
    const count = scope.counter("steps_total", opts);
    count.incBy(1.5); fails(() => count.incBy(-1), RangeError);
    assert(count.get() === 1.5, "float counter"); count.reset();
    assert(count.get() === 0, "counter reset");
    const signed = scope.intGauge("offset", opts);
    signed.set(-(1n << 63n)); signed.add(2); signed.dec();
    assert(signed.get() === -(1n << 63n) + 1n, "signed gauge");
    fails(() => signed.set(1n << 63n), RangeError);
    const unsigned = scope.gauge("bytes", {...opts,valueType:"u64"});
    unsigned.set((1n << 64n)-1n); unsigned.sub(1n);
    assert(unsigned.get() === (1n << 64n)-2n, "unsigned gauge");
    const sc = scope.counter("signed_total", {...opts, valueType:"i64"});
    sc.incBy(3n); fails(() => sc.incBy(-1n), RangeError);
    assert(sc.get() === 3n, "signed counter");

    const histogram = scope.histogram("latency", {help: "Latency", buckets: [1, 2]});
    histogram.observe(1.5);
    assert(histogram.getSampleCount() === 1n && histogram.getSampleSum() === 1.5, "observations");
    assert(histogram.snapshot().buckets[1].cumulativeCount === 1n, "buckets");
    fails(() => scope.histogram("latency", {help: "Latency", buckets: [0.5, 2]}));

    const nativeCounter = (await va.gather()).find(f => f.name === "native_events_total");
    assert(nativeCounter.type === "counter" && nativeCounter.metrics[0].value === 7, "native counter snapshot");
    const exported = Codec.unmarshal(Codec.marshal(nativeCounter));
    assert(exported.metrics[0].value === 7, "export native counter snapshot");
    fails(() => va.intCounter(nativeCounter.name, {help:nativeCounter.help}));
    const impostor = scope.intCounter(nativeCounter.name, {help:nativeCounter.help});
    fails(() => va.unregister(impostor));
    fails(() => va.register(impostor));
    const native = (await va.gather()).find(f => f.name === "spore_scrape_collector_errors");
    assert(native.metrics[0].value === 0, "read native sample");
    fails(() => va.gauge(native.name, {help:native.help}));
    fails(() => va.unregister(native));
    assert((await va.gather()).find(f => f.name === native.name).metrics[0].value === 0, "native ownership");
}
if (Instance.getVar("retry") && shared.get() === 1n) throw Error("restart probe");
