const jobs = Channel.get("jobs");
const count = Instance.getVar("count");

for (let id = 1; id <= count; id++) {
    const job = Message.builder()
        .setField("id", Codec.marshal(id))
        .build();
    await jobs.send(job);
}
jobs.close();
