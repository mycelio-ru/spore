const jobs = Channel.get("jobs");

for (;;) {
    let job;
    try {
        job = await jobs.recv();
    } catch (error) {
        if (error instanceof ChannelClosedError) break;
        throw error;
    }
    const id = Codec.unmarshal(job.getField("id"));
    console.log("Processed job", id);
}
console.log("Queue drained");
