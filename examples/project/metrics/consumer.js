const va = Metric.get("va");
const events = va.intCounter("pipeline_events_total", {help: "Pipeline events observed in this registry"});
const channel = Channel.get("events");

while (Instance.isRunning()) {
    await channel.recv();
    events.inc();
    const families = await va.gather();
    const delivered = families.find(f => f.name === "spore_channel_delivered_total");
    console.log(`va events=${events.get()}, delivered=${delivered.metrics[0].value}`);
}
