const r = Metric.get("system");
const opts = {help:"Scrape probe"};
r.intCounter("native_total", opts).inc();
r.pullingGauge("healthy", opts, () => 7);
let n = 0;
r.pullingGauge("flaky", opts, () => {
    n++;
    if (n === 1) throw Error("first scrape");
    if (n === 3) {
        const until = Date.now() + 1200;
        while (Date.now() < until) {}
    }
    return n;
});
r.intGauge("probe_ready", opts).set(1);
await Channel.get("hold").recv();
