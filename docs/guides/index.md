# Guides

Each guide pairs a task with a runnable project. Start in the directory containing the project's `config.toml` and run `spore serve` after preparing any input files. Press Ctrl+C after checking the output.

| Task | Project | Requirements |
|---|---|---|
| [Print a greeting from group variables](../getting-started.md) | [Hello World](../../examples/projects/hello-world/) | Spore |
| [Send work between two instances](producer-consumer.md) | [Producer and consumer](../../examples/projects/producer-consumer/) | Spore |
| [Serve a JSON endpoint](http-service.md) | [HTTP service](../../examples/projects/http-service/) | Spore, port 8080 and an HTTP client such as curl |
| [Read and write JSON files](file-processing.md) | [File processing](../../examples/projects/file-processing/) | Spore and a writable project directory |
| [Run a model on the CPU](inference.md) | [Local inference](../../examples/projects/inference/) | Spore and the ONNX Runtime CPU library |
| [Ask an agent to check stock](ai-agent.md) | [Stock lookup agent](../../examples/projects/ai-agent/) | Spore and a chat service with tool calling |
| [Annotate a video](video-processing.md) | [Video processing](../../examples/projects/video-processing/) | Spore and FFmpeg with `libx264` |
| [Find a burst in a recording](signal-processing.md) | [Signal processing](../../examples/projects/signal-processing/) | Spore |

For the configuration fields and method signatures, see the [built-in APIs](../modules/index.md).
