# Messaging

Use a channel to transfer a value between instances. Choose the simplest path that fits the data.

| When you want to… | Use |
|---|---|
| Pass a single typed item or wait for work | [Channel](channel.md) |
| Keep several fields together, such as a frame and its timestamp | [Message](message.md) |
| Forward every item to one or more channels without writing a relay | [Pipe](pipe.md) |

## Follow one job

![A producer and a consumer share a one-slot queue named jobs.](../../asset/producer-consumer.svg)

In the [working example](../../guides/producer-consumer.md), the producer encodes a job ID as bytes and puts it in a message. The queue holds one message. A second send waits until the receiver makes room. After the last send, the producer closes the channel and the consumer drains it.

Multiple receivers on one queue compete for items. To send each item to several consumers, give each consumer its own destination channel and connect the destinations with a pipe.

## Choose a completion signal

Decide which participant owns closure. A producer exiting or restarting does not close its queue. A successful send means the channel accepted a value. If your application needs confirmation that processing finished, send a reply on another channel.
