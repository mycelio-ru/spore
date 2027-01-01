# Send jobs between two instances

Run a producer and a consumer on a single JavaScript worker thread. The producer sends three job IDs, then closes the channel. The consumer reads every accepted job before it detects the end of the stream.

[Example project](../../examples/projects/producer-consumer/) · [Channel API](../modules/messaging/channel.md) · [Message API](../modules/messaging/message.md)

![The producer sends a job to the single-slot jobs channel. The consumer receives it.](../asset/producer-consumer.svg)

## Set up the project

You only need [Spore](../installation.md). From a checkout, use `cd examples/projects/producer-consumer`. To recreate the project, start with an empty directory containing a `src/` folder and save the following three files.

### config.toml

```toml
[logging]
level = "info"

[runtime]
module_dir = "./src"
instance_threads = 1

[[channel]]
id = "jobs"
capacity = 1
publish = true

[[module]]
name = "producer"
entrypoint = "main.js"

[[module]]
name = "consumer"
entrypoint = "consumer.js"

[[instance]]
id = "senders"
module = "producer"

[[instance.vars]]
count = 3

[[instance]]
id = "receivers"
module = "consumer"
```

Each group starts one instance. Both see `jobs` because `publish = true`. With capacity one and the default `block` policy, the next send waits if the previous job is still queued. While a send or receive is waiting, the other instance can run on the same thread.

### src/main.js

```js
const jobs = Channel.get("jobs");
const count = Instance.getVar("count");

for (let id = 1; id <= count; id++) {
    const job = Message.builder()
        .setField("id", Codec.marshal(id))
        .build();
    await jobs.send(job);
}
jobs.close();
```

`Codec.marshal` turns a number into bytes, which a message can carry in a named field. Awaiting `send` confirms that the channel accepted the job. The consumer may still be processing it. This project has a single sender, so it can safely close the channel after the last send.

### src/consumer.js

```js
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
```

Keep the `try` block around the read alone. That way, an error in the job handler cannot be mistaken for the end of input. The consumer exits only after the closed queue is empty.

## Run and check the result

```sh
spore serve
```

Look for these four messages in order, even if other log lines appear between them.

```text
Processed job 1
Processed job 2
Processed job 3
Queue drained
```

Check for two `Instance completed` messages and press Ctrl+C.

## Try a direct handoff

Change `capacity` to `0` and restart the server. You should see the same output. With no space to buffer a job, each send waits for a receiver. If you omit `jobs.close()`, the receiver keeps waiting after job 3. Stopping a producer does not close its channels.
