const system = Metric.get("system");
const va = Metric.get("va");
const opts = {help: "Pipeline events observed in this registry"};
const sent = system.intCounter("pipeline_events_total", opts);
const events = va.intCounter("pipeline_events_total", opts);
const starts = system.intCounter("producer_starts_total", {help: "Producer starts"});

starts.inc();
if (starts.get() === 2n) {
    sent.inc();
    events.inc();
    await Channel.get("events").send(Message.builder().build());
}
