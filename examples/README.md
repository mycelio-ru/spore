# Spore examples

Start with [Hello World](projects/hello-world/) or the [producer and consumer](projects/producer-consumer/). Each project under [projects/](projects/) includes a configuration, JavaScript sources, and a link to its [guide](../docs/guides/index.md). Both examples run locally with just the Spore binary.

For a reference covering all resource types, see the [annotated configuration](../docs/config.md#complete-configuration) and [matching files](config/).

## Shared services for larger projects

Some projects under [project/](project/) use the [shared Compose file](compose.yaml). Run the following commands from the directory containing this README.

```sh
docker compose up -d --wait
```

By default, MediaMTX uses port 8554 and SurrealDB uses port 8000. For a local-only setup, set `SPORE_RTSP_PUBLISH=127.0.0.1:8554` and `SPORE_DB_PUBLISH=127.0.0.1:8000` in the environment before starting the services. Set `SURREAL_PASS` for the example database.

To publish the [sample video](asset/media/person-bicycle-car-detection.mp4) as a camera for the media examples, enable the camera profile. The stream is available at `rtsp://127.0.0.1:8554/camera`.

```sh
docker compose --profile camera up -d
```

For the [agent](project/agent/README.md) and [tool](project/llm/README.md) projects, start the CPU x86-64 vLLM service. The first run downloads the image and model weights. The service exposes Qwen on `127.0.0.1:8001` by default.

```sh
docker compose up -d --wait vllm
```

Stop the services with `docker compose --profile camera --profile llm down`. This preserves the named volumes, including `spore_surrealdb-data`. Adding `-v` removes the volumes and their data.
