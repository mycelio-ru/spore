const input = Volume.get("source").get("jobs.json");
const jobs = JSON.parse(await input.readText());
const ready = jobs.filter(job => job.ready).map(job => job.id);

const output = Volume.get("results").get("ready.json");
await output.write(Codec.marshal(ready).toUint8Array());
console.log("Ready jobs", ready.length);
