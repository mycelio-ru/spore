# Send three jobs over one channel

Run `spore serve` in this directory. The receiver logs `Processed job 1`, `Processed job 2`, `Processed job 3`, then `Queue drained`. Press Ctrl+C to stop the server. No external service is required.

[Follow the guide](../../../docs/guides/producer-consumer.md) to try a channel with no buffer and see how closure affects the receiver.
