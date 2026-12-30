# Spore

## Установка

Для Linux с glibc 2.39 или новее и macOS доступны сборки x86_64 и ARM64. Чтобы установить Spore без клонирования репозитория, выполните

```sh
curl -fsSL https://raw.githubusercontent.com/mycelio-ru/spore/main/hack/install.sh | sh
"$HOME/.local/bin/spore" --version
```

Скрипт выбирает наибольшую стабильную версию `vX.Y.Z` со сборкой для вашей платформы. Если такой версии нет, он скачивает `latest` из ветки `main`. Для автоматического выбора нужен `jq`. Для всех вариантов нужны `curl`, `tar` и `sha256sum` или `shasum`.

Скрипт проверяет SHA-256 архива и устанавливает бинарник в `~/.local/bin/spore` без `sudo`. Если каталога нет в `PATH`, скрипт выводит команду для его добавления. Выполните её в текущем терминале и добавьте в `~/.bashrc` или `~/.zshrc` для новых сеансов.

Из корня репозитория можно запустить скрипт напрямую. Для установки в другой каталог укажите `SPORE_INSTALL_DIR`. У вас должны быть права на запись в этот каталог.

```sh
./hack/install.sh
./hack/install.sh v0.1.0                  # конкретная версия
./hack/install.sh latest                  # сборка из main
SPORE_INSTALL_DIR=/usr/local/bin ./hack/install.sh
```

## Сборка

Для сборки нужны Rust, Make, [Zig 0.15.2](https://ziglang.org/download/#release-0.15.2) и [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild). На Ubuntu установите `build-essential`, на macOS — Xcode Command Line Tools.

Добавьте каталог с исполняемым файлом `zig` в `PATH` и установите плагин Cargo один раз.

```sh
cargo install --locked cargo-zigbuild --version 0.25.1
```

На macOS GitHub Actions выбирает системный Clang для линковки. Чтобы повторить эту настройку локально, перед сборкой задайте переменную для своей архитектуры.

```sh
export CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER=clang  # Apple Silicon
export CARGO_TARGET_X86_64_APPLE_DARWIN_LINKER=clang   # Intel
```

Для сборки и проверки версии выполните из корня репозитория

```sh
make build
"target/$(rustc --print host-tuple)/release/spore" --version
```

В путях ниже `<target>` — значение `TARGET` или результат `rustc --print host-tuple` для локальной сборки.

| Команда | Результат |
|---|---|
| `make build` | Релизный бинарник `target/<target>/release/spore` |
| `make debug` | Бинарник с отладочной информацией `target/<target>/debug/spore` |
| `make test` | Тесты всего workspace через Cargo |

Бинарник поддерживает CPU, CUDA и экспорт метрик. Для выбора этих возможностей пересборка не требуется.

| Возможность | Как использовать |
|---|---|
| ONNX на CPU или CUDA | По умолчанию [модель](docs/config.md#модели) работает на CPU. Для GPU задайте `provider = "cuda"` и при необходимости `device_id`. Spore загружает ONNX Runtime при открытии модели. Для CUDA нужна [библиотека с GPU-провайдером](examples/project/inference/README.md#запуск-на-nvidia). |
| Экспорт метрик | Включите HTTP-экспортёр в [`[system.metrics]`](docs/config.md#метрики-и-экспорт). По умолчанию он отдаёт текст, по запросу через `Accept` — Protobuf. В JS оба формата доступны через `Metric.encode()`. |
| Pushgateway | Задайте адрес в `[system.metrics.push]` и вызовите `registry.push()` в JS. HTTP-экспортёр можно оставить выключенным. |
| Метрики процесса (Linux) | Укажите `process = true` в `[system.metrics]` для текущего процесса или выберите PID через `registry.process({pid})` в JS. |
| Таймеры пониженной точности (Linux) | Передайте `{coarse: true}` в `startTimer()` или `time()` гистограммы. |

В JS [`Metric.capabilities()`](docs/api.md#metric) показывает доступные возможности платформы. Чтобы отправить метрики, укажите адрес Pushgateway даже при `push === true`.

### Разработка в Zed

Откройте корень репозитория в Zed. Выберите в палитре команд `task: spawn`, затем [задачу](.zed/tasks.json) `Spore: Build` или `Spore: Test`. Диагностику Rust выполняет штатный rust-analyzer.

Для отладки поставьте точку останова в Rust и откройте конфигурацию проекта Spore. Оставьте TOML-файл активным и выберите в отладчике [Spore: Debug serve (active TOML)](.zed/debug.json). Zed выполнит `make debug` и создаст ссылку `target/zed-spore` на бинарник для текущей платформы. CodeLLDB запустит `spore serve --config` с путём к открытому файлу.

### Кросс-компиляция и релизы

По умолчанию `make build` собирает Spore для текущей платформы. Для Linux ARM64 на машине Linux x86_64 выполните

```sh
rustup target add aarch64-unknown-linux-gnu
make build TARGET=aarch64-unknown-linux-gnu
```

Бинарник появится в `target/aarch64-unknown-linux-gnu/release/spore`. Файл для текущей машины останется на месте.

Стандартные сборки Spore для Linux GNU требуют **glibc 2.39 или новее**. Версию на устройстве можно узнать командой `getconf GNU_LIBC_VERSION`. Для более ранних версий задайте `GLIBC` при вызове `make build` или `make debug`.

Для [Jetson Xavier NX](docs/ai/jetson.md#213-собрать-spore-через-make) с glibc 2.31 выберите одну из команд.

```sh
# На самой плате
CARGO_BUILD_JOBS=1 make build GLIBC=2.31

# На рабочей станции с установленным таргетом ARM64
make build TARGET=aarch64-unknown-linux-gnu GLIBC=2.31
```

Для одной архитектуры путь к бинарнику одинаков при всех значениях `GLIBC`. Если нужны оба варианта, сохраните первый перед следующей сборкой.

### GitHub Actions

| Событие | Действия [Build Spore](.github/workflows/build.yml) |
|---|---|
| Push в любую ветку, включая прямой push в `main` | Запускает `make test` на Linux x86_64 |
| Слияние PR в `main` | После успешных тестов собирает четыре варианта и обновляет [релиз `latest`](https://github.com/mycelio-ru/spore/releases/tag/latest) и его тег, если коммит всё ещё на вершине `main` |
| Push тега с префиксом `v`, например `v0.1.0` | Собирает четыре варианта и публикует отдельный [версионный релиз](https://github.com/mycelio-ru/spore/releases) с автоматически созданным описанием. Тег и релиз `latest` остаются прежними |
| [Actions → Build Spore → Run workflow](https://github.com/mycelio-ru/spore/actions/workflows/build.yml) | Собирает четыре варианта без публикации |

Для тестов CI устанавливает FFmpeg и ONNX Runtime CPU и [генерирует тестовые модели](examples/project/inference/README.md#получение-модели). Для сборки Linux и macOS на x86_64 и ARM64 каждый раннер выполняет `make build` и проверяет `spore --version`. Архивы `spore-<target>.tar.gz` и файлы `.sha256` доступны в **Artifacts**. Перед публикацией GitHub Actions проверяет все четыре контрольные суммы.

Для выпуска версии отправьте тег на коммит с нужной версией в `Cargo.toml`. Повторная публикация того же версионного тега завершится ошибкой и сохранит исходные файлы. Для обновления `latest` репозиторий должен разрешать изменение опубликованного релиза и перемещение тега `latest`.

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
