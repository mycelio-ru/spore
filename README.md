# Spore

## Общие сервисы примеров

Из корня репозитория перейдите в каталог примеров и запустите MediaMTX и SurrealDB.

```sh
cd examples
docker compose up -d --wait
```

MediaMTX доступен на `127.0.0.1:8554`, SurrealDB — на `127.0.0.1:8000`. SurrealKV записывает базу в `/data/spore` внутри именованного Docker-тома `spore_surrealdb-data`. Обычный `docker compose down` сохраняет том для следующего запуска. Команда `docker compose down -v` удаляет его вместе с базой. [Общий Compose](examples/compose.yaml)

Чтобы добавить тестовую камеру для `media` и `simple-va`, включите профиль `camera`. Сервис читает [ролик из общего каталога](examples/asset/media/person-bicycle-car-detection.mp4) и публикует поток по адресу `rtsp://127.0.0.1:8554/camera`.

```sh
docker compose --profile camera up -d
```

Для остановки MediaMTX, SurrealDB и камеры выполните `docker compose --profile camera down`. Для отдельного запуска примера используйте Compose-файл из его каталога.

Для [агента из JS](examples/project/agent/README.md) и [примеров с инструментом](examples/project/llm/README.md) запустите из каталога `examples` отдельный сервис профиля `llm`. [vLLM на CPU x86-64](https://docs.vllm.ai/en/stable/getting_started/installation/cpu/) обслуживает Qwen на `127.0.0.1:8001`. При первом запуске скачиваются образ и веса модели.

```sh
docker compose up -d --wait vllm
```
