# Развёртывание Spore на NVIDIA Jetson

Первой разворачиваем систему на Jetson Orin NX (`192.168.88.249`), второй — на Jetson Xavier NX (`192.168.88.253`). На каждой плате проверяем один и тот же сценарий: Spore принимает RTSP, YOLO26n находит людей и автомобили, Canvas рисует рамки, MediaMTX записывает обработанное видео. Сначала используем воспроизводимый ролик, затем рабочую камеру. [Пример simple-va](../../examples/project/simple-va/README.md)

**Текущий этап — Orin NX.** Работы на Xavier NX отложены. Результаты общих шагов ниже указаны по платам.

**Orin NX, 15 декабря 2026 года.** CPU-часть раздела 2 принята на ревизии `6e99787`. GPU-комплект ORT 1.27.0 собран и принят на Orin в 10:13 МСК. Проверены результаты CPU/CUDA, профиль выполнения и отказ при недоступном устройстве. Артефакты и журналы сохранены в `~/.local/state/spore/orin/part3-ort127-Qr9bCFQf/`. Сквозной прогон YOLO с GPU и записью относится к разделу 4.

15 декабря на Orin пройден сквозной GPU-тест на публичном ролике. MediaMTX и SurrealDB работают из `/opt/nvp/compose.yaml`. После теста источник с роликом остановлен. Отчёт на плате — `~/.local/state/spore/orin/part4-nvp-QRsJZsHm/`.

**Orin NX, 16 декабря 2026 года.** Рабочую камеру публикует постоянная служба `spore-orin.service` с GPU-релизом `56c4cd1`. Проверены штатная остановка, откат на CPU и возврат на GPU. После контрольной перезагрузки служба автоматически возобновила публикацию 1920×1080 и запись. Подробности приёмки приведены в разделах 4.4 и 5.3, замеры задержки — в разделе 4.5.

## 1. Результаты инспекции

Обе платы осмотрены 14 декабря 2026 года по SSH от пользователя `nvp` в режиме чтения. Модель сверена по device tree, пакеты — по `dpkg`, доступ к GPU — вызовами CUDA Driver API и `cudaGetDeviceCount`. Изначально предполагался AGX Orin. По адресу `.249` плата представилась как **NVIDIA Jetson Orin NX Engineering Reference Developer Kit**. Если появится отдельный AGX Orin, для него потребуется собственный замер. Исходники Spore сверены на ревизии `bb78bcf`.

| Параметр | Первая плата · Orin NX | Вторая плата · Xavier NX |
|---|---|---|
| SSH | `nvp@192.168.88.249` | `nvp@192.168.88.253` |
| Модуль и SoC | P3767-0000, Tegra234 | P3668-0000, Tegra194 |
| Система | JetPack 7.2, L4T 39.2.0, Ubuntu 24.04.4 aarch64, ядро `6.8.12-1021-tegra` | JetPack 5.1.6, L4T 35.6.4, Ubuntu 20.04.6 aarch64, ядро `5.10.216-tegra` |
| ABI пользовательского окружения | glibc 2.39, до `GLIBCXX_3.4.33` | glibc 2.31, до `GLIBCXX_3.4.28` |
| CUDA | 1 GPU, compute capability 8.7 (`sm_87`), Driver API и Runtime 13.2, nvcc 13.2.78 | 1 GPU, compute capability 7.2 (`sm_72`), Driver API 11.4, Runtime 11.8. Установлены toolkit 11.4 и 11.8, выбран 11.8 |
| Библиотеки NVIDIA | cuDNN 9.20.0, TensorRT 10.16.2 | cuDNN 8.6.0, TensorRT 8.5.2 |
| ONNX Runtime (ORT) | В кеше загрузчика и проверенных каталогах библиотек `libonnxruntime.so` не обнаружена | `~/onnxruntime/build/Linux/Release/libonnxruntime.so.1.19.2`, рядом CUDA- и shared-провайдеры |
| Ресурсы при осмотре | 8 ядер онлайн, 15 GiB RAM видны ОС, около 14 GiB доступны, swap 2 GiB, на корневом NVMe свободно 417 GiB | 6 ядер онлайн, 6,7 GiB RAM видны ОС, около 5,9 GiB доступны, zram 3,3 GiB, на корневом NVMe свободно 414 GiB |
| Режим питания | 25 W, режим 3 | 15 W, режим 2 (`MODE_15W_6CORE`) |
| Инструменты сборки | GCC 13.3, CMake 3.28.3, Python 3.12.3, nvcc в `/usr/local/cuda/bin` | GCC 9.4, CMake 3.16.3, Python 3.8.10 |
| Медиасервисы | Docker 29.7.2 активен, Compose 5.4.0 установлен | Docker 26.1.3 активен, Compose не найден |

На момент первичной инспекции на обеих платах в окружении SSH отсутствовали `spore`, `cargo`, `rustc`, `ffmpeg` и `ffprobe`. У `nvp` нет доступа к сокету Docker. TCP-порт 8554 при осмотре свободен. На Xavier отдельный тест C API выполнил модель на CPU и GPU (см. 3.2). Результаты подготовки и сборки приведены в пункте 2.1. [JetPack 7.2](https://developer.nvidia.com/embedded/jetpack/downloads/archive-7.2) · [JetPack 5.1.6](https://developer.nvidia.com/embedded/jetpack-sdk-516)

### 1.1. Orin NX

- [x] Провести инспекцию Orin NX по SSH.

### 1.2. Xavier NX

- [x] Провести инспекцию Xavier NX по SSH.

## 2. Собрать Spore на каждой плате и проверить CPU

### 2.1. Подготовить нативный релиз и модели

Собрать два релиза из одного Git-коммита и одного `Cargo.lock`. Первую сборку выполнить по SSH на Orin, вторую — на Xavier. Каждая плата компилирует, проверяет и хранит свой бинарник. Для проверки установленной на Xavier ORT 1.19.2 взять ревизию Spore с реализованными шагами 2.4.9.1–2.4.9.2. [Переход на C API 19](inference.md#ort-api-19)

#### 2.1.1. Получить исходники для сборки

На Orin и Xavier корень рабочей копии для сборки и развёртывания — `/opt/spore`. Перед развёртыванием выбрать ветку этого репозитория и записать её имя в `SPORE_BRANCH` на обоих хостах. Для пользователя `nvp` на обеих платах проверен доступ на чтение репозитория по HTTPS.

Для первого развёртывания на плате нужен Git. Администратор один раз создаёт пустой каталог командой `sudo install -d -m 0755 -o nvp -g "$(id -gn nvp)" /opt/spore`. Затем `nvp` выполняет команды ниже на каждой плате.

```sh
set -e
: "${SPORE_BRANCH:?Задайте имя ветки развёртывания}"
git clone --branch "$SPORE_BRANCH" https://git.sourcecraft.dev/mycelio/spore.git /opt/spore
cd /opt/spore
git branch --show-current
git rev-parse HEAD
```

##### 2.1.1.1. Клонировать репозиторий на Orin NX

- [x] Клонировать выбранную ветку в `/opt/spore` на Orin NX.

##### 2.1.1.2. Клонировать репозиторий на Xavier NX

- [x] Клонировать выбранную ветку в `/opt/spore` на Xavier NX.

##### 2.1.1.3. Сверить ревизию релиза

Для следующего развёртывания использовать тот же клон. В `/opt/spore` выполнить `git fetch origin`, `git switch "$SPORE_BRANCH"` и `git merge --ff-only "origin/$SPORE_BRANCH"`.

- [x] Перед сборкой сверить имя ветки и полный SHA `HEAD` на обеих платах с выбранной ревизией релиза.

Для сборки 14 декабря обе платы использовали ветку `fea/jetson`, коммит `bb78bcfaba98605c67b8cd037c2ec6f72a929b05`. SHA-256 файла `Cargo.lock` перед сборкой — `3b423924698e3ae4fa7c9c0bfe1536453ca333e81e351b7e7c5e540a24d10564`. Эта ревизия использует C API 23. Проверка Spore с ORT 1.19.2 на Xavier потребует новой сборки после шагов 2.4.9.1–2.4.9.2 плана инференса.

#### 2.1.2. Подготовить окружение сборки

- [x] На каждой плате перейти в `/opt/spore`. Проверить `uname -m`, `df -h .` и `free -h`. Подготовить GNU Make и нативный C/C++ toolchain (пакет `build-essential` в Ubuntu), CMake, `pkg-config` и curl. Установить rustup для пользователя `nvp` и добавить `$HOME/.cargo/bin` в `PATH`. Для первой сборки использовать Rust 1.100.0, как в рабочем окружении проекта. В выводе `rustc -vV` ожидается `host: aarch64-unknown-linux-gnu`. [Установка rustup](https://rust-lang.org/tools/install/)

```sh
. "$HOME/.cargo/env"
rustup toolchain install 1.100.0 --profile minimal
export RUSTUP_TOOLCHAIN=1.100.0
rustc -vV
cargo --version
sha256sum Cargo.lock
```

На обеих платах установлены Rust и Cargo 1.100.0 для `aarch64-unknown-linux-gnu`. В новой SSH-сессии под `nvp` подключить окружение командой `. "$HOME/.cargo/env"`.

#### 2.1.3. Собрать Spore через Make

- [x] Из `/opt/spore` в той же SSH-сессии выполнить `make build`. Цель `build` собирает release-бинарник `spore` с фичами по умолчанию, включая `cuda`. Число параллельных задач Cargo задать через `CARGO_BUILD_JOBS` с учётом памяти платы. Если на Orin не хватит памяти, повторить с `CARGO_BUILD_JOBS=1 make build`. ONNX Runtime понадобится при открытии модели. [Makefile](../../Makefile) · [Фичи Spore](../../crates/spore/Cargo.toml) · [Параллелизм Cargo](https://doc.rust-lang.org/cargo/reference/config.html#buildjobs)

##### 2.1.3.1. Сборка на Orin NX

- [x] Orin NX (`nvp@192.168.88.249`) — `CARGO_BUILD_JOBS=2 make build`.

##### 2.1.3.2. Сборка на Xavier NX

- [x] Xavier NX (`nvp@192.168.88.253`) — `CARGO_BUILD_JOBS=1 make build`.

#### 2.1.4. Проверить и идентифицировать бинарник

- [x] Проверить результат на той же плате. Текущая цель `build` вызывает Cargo без `--locked`, поэтому перед приёмкой сверить `Cargo.lock` с выбранным коммитом. `file` должен показать AArch64, `ldd` — разрешить все зависимости, `--version` — завершиться успешно. Записать SHA-256 бинарника вместе с моделью платы, версией JetPack, версией Rust, Git SHA и хешем `Cargo.lock`. Для следующих шагов добавить каталог этого бинарника в `PATH` текущей SSH-сессии.

```sh
git diff --exit-code HEAD -- Cargo.lock
file target/release/spore
ldd target/release/spore
./target/release/spore --version
sha256sum target/release/spore
export PATH="$PWD/target/release:$PATH"
```

14 декабря 2026 года обе платы собрали коммит из 2.1.1.3 под Rust 1.100.0. В каждой сборке `cargo tree` подтвердил фичи `ort/cuda`, `ort/load-dynamic` и `ort/api-23`. Путь к бинарнику на каждой плате — `/opt/spore/target/release/spore`.

| Плата | JetPack | Время `make build` по Cargo | Проверка на плате | SHA-256 бинарника |
|---|---|---|---|---|
| Orin NX | 7.2 | 14 мин 15 с | AArch64, зависимости разрешены, `spore 0.1.0`, `Cargo.lock` совпал | `7a08aa15c18b37b81b04716b7360536199b44445630a8ad73ec97cb0a835011f` |
| Xavier NX | 5.1.6 | 66 мин 56 с | AArch64, зависимости разрешены, `spore 0.1.0`, `Cargo.lock` совпал | `5211321fb98263695c4742629cb5e394c13aa308d0daf019f748e1091671f226` |

15 декабря на Orin повторная сборка через `make build` из ревизии `6e99787` заняла 1 мин 40 с. SHA-256 бинарника и `Cargo.lock` совпали с результатом от 14 декабря. Архитектура AArch64, зависимости и версия бинарника проверены. Вывод сохранён в `make.log` и `build.txt` в каталоге отчёта из 2.1.5.2.

#### 2.1.5. Подготовить модели и тестовый ролик на каждой плате

Общий загрузчик сохраняет восемь ONNX-файлов и словарь OCR в `examples/asset/model/` (около 449 МиБ). Для приёмки Jetson нужны три модели из этого набора. Тестовый ролик уже входит в Git и находится в `examples/asset/media/`. Пути ниже отсчитываются от `/opt/spore`. [Загрузчик](../../examples/asset/model/download.sh) · [Модели и лицензии](example.md)

| Файл в общем каталоге | Где используется при приёмке |
|---|---|
| `double.onnx` | `examples/project/inference/model/` — числовые проверки CPU и CUDA в 2.3 и 3.3.1 |
| `double-profile.onnx` | Тот же каталог — подтверждение двух вызовов `Mul` на CUDA в 3.3.2 |
| `yolo26n.onnx` | `examples/project/simple-va/asset/` — детекция в RTSP-потоке в разделе 4 |

##### 2.1.5.1. Зафиксировать источник моделей

- [x] Обе тестовые модели опубликованы в `mycelio/spore` на Hugging Face в ревизии `b987b70f78e00fcd380e113b93d821eddde213b8`. Для YOLO26n загрузчик использует отдельный репозиторий `josazar/yolo26n-onnx`. Ревизии источников и SHA-256 каждого файла закреплены в загрузчике. [Тестовые модели Spore](https://huggingface.co/mycelio/spore/tree/b987b70f78e00fcd380e113b93d821eddde213b8/double) · [Загрузчик](../../examples/asset/model/download.sh)

##### 2.1.5.2. Запустить общий загрузчик на плате

Взять в `/opt/spore` ревизию с новой структурой примеров по шагу 2.1.1.3. Загрузку выполняет пользователь `nvp` на самой плате.

```sh
cd /opt/spore
sh examples/asset/model/download.sh
```

Загрузчик сверяет SHA-256 при каждом запуске. Файл с верной суммой используется повторно. Новый файл занимает своё место после успешной проверки. Код выхода 0 означает, что весь набор готов.

- [x] Orin NX — общий загрузчик завершился с кодом 0. На 15 декабря в `/opt/spore` проверена ревизия `6e997872b7f1cc38e4beba5dc3bd059a157ea0f5` ветки `fea/jetson`. В `~/.local/state/spore/orin/part2-6e99787-aJCvw4i6/` сохранены `revision` и `assets.sha256` для восьми моделей, словаря OCR и ролика.
- [ ] Xavier NX — повторить после возобновления работ на этой плате.

При прогоне 14 декабря на ревизии `bb78bcf` обе платы получили `double*.onnx` по SSH, а YOLO, ролик и CPU-архив ORT — через `prepare.sh`. Для этих файлов контрольные суммы уже проверены. На Xavier по-прежнему проверена только прежняя раскладка.

##### 2.1.5.3. Подготовить файлы по путям конфигураций

Конфигурация `va` читает модели из общего каталога. В `inference` и `simple-va` пути к моделям заданы относительно TOML, а Compose в `simple-va` монтирует ролик из своего `asset/`. После успешного шага 2.1.5.2 скопировать проверенные файлы в эти каталоги. [CPU](../../examples/project/inference/config.toml) · [CUDA](../../examples/project/inference/cuda.toml) · [Simple VA](../../examples/project/simple-va/config.toml) · [Compose с записью](../../examples/project/simple-va/compose.yaml)

```sh
set -e
cd /opt/spore
models=examples/asset/model
inference=examples/project/inference/model
assets=examples/project/simple-va/asset
clip=examples/asset/media/person-bicycle-car-detection.mp4

install -d "$inference" "$assets"
install -m 0644 "$models/double.onnx" "$models/double-profile.onnx" "$inference/"
install -m 0644 "$models/yolo26n.onnx" "$clip" "$assets/"

cmp "$models/double.onnx" "$inference/double.onnx"
cmp "$models/double-profile.onnx" "$inference/double-profile.onnx"
cmp "$models/yolo26n.onnx" "$assets/yolo26n.onnx"
cmp "$clip" "$assets/person-bicycle-car-detection.mp4"
```

- [x] Orin NX — все четыре файла побайтно совпали с общими моделями и роликом.
- [ ] Xavier NX — повторить ту же проверку после шага 2.1.5.2.

### 2.2. Установить ONNX Runtime на целевых хостах

| Куда устанавливать | Первый запуск на CPU | Для запуска на CUDA |
|---|---|---|
| Orin NX · `nvp@192.168.88.249` | Официальный архив `onnxruntime-linux-aarch64-1.23.2.tgz` из 2.2.1 | Повторить установку с комплектом для JetPack 7.2 и `sm_87` из 3.1 |
| Xavier NX · `nvp@192.168.88.253` | Тот же архив CPU | Для первого прогона выбрать установленную ORT 1.19.2 по пути из 3.2 |

#### 2.2.1. Установить CPU-библиотеку

- [ ] На каждой плате после 2.1.5.3 выполнить `prepare.sh` из примера `simple-va`. Скрипт проверит локальные YOLO и ролик и подготовит CPU-комплект ORT 1.23.2 для AArch64. Команды ниже выполняются под пользователем `nvp`. Для каждого комплекта создаётся свой каталог с версией. Требуемые основной CPU-библиотекой символы `GLIBC_2.27` и `GLIBCXX_3.4.22` проверены на рабочей станции и доступны на обеих платах. [Контрольная сумма CPU-архива](../../examples/project/simple-va/prepare.sh)

```sh
set -e
cd /opt/spore
sh examples/project/simple-va/prepare.sh
package=onnxruntime-linux-aarch64-1.23.2
archive_dir="$PWD/examples/project/simple-va/asset"
digest=7c63c73560ed76b1fac6cff8204ffe34fe180e70d6582b5332ec094810241e5c
archive="$archive_dir/$package.tgz"
printf '%s  %s\n' "$digest" "$archive" | sha256sum --check
install_root="$HOME/.local/opt/spore-ort"
mkdir -p "$install_root"
tar -xzf "$archive" -C "$install_root"
export ORT_DYLIB_PATH="$install_root/$package/lib/libonnxruntime.so.1"
file -L "$ORT_DYLIB_PATH"
ldd "$ORT_DYLIB_PATH"
```

**Orin NX — выполнено.** 15 декабря проверен архив по новому пути и подтверждено побайтное совпадение установленной библиотеки с файлом из архива. Результаты `file -L` (AArch64), `ldd` и SHA-256 сохранены в `cpu-ort.txt` в каталоге отчёта из 2.1.5.2. Путь к CPU-библиотеке — `/home/nvp/.local/opt/spore-ort/onnxruntime-linux-aarch64-1.23.2/lib/libonnxruntime.so.1`.

#### 2.2.2. Установить и проверить библиотеки CUDA

- [x] Orin — установлен комплект из 3.1.3, `file -L` подтвердил AArch64, зависимости библиотек разрешены.
- [ ] Xavier — для первого прогона использовать библиотеку из 3.2. Выполнить `file -L` и `ldd` также для `libonnxruntime_providers_shared.so` и `libonnxruntime_providers_cuda.so`, расположенных рядом с основной библиотекой ORT.

Установка проверена, когда `file -L` показывает AArch64, а `ldd` находит все зависимости выбранного комплекта. Сохранить абсолютный `ORT_DYLIB_PATH` для запуска Spore и настройки его службы. Фактическую загрузку библиотеки проверяем по пути в журнале Spore при запуске модели.

### 2.3. Проверить CPU на каждой плате

Из `/opt/spore/examples/project/inference` в той же SSH-сессии выполнить `spore serve --config config.toml` с локально собранным `spore` из 2.1 и CPU-библиотекой из 2.2. Каждый из двух CPU-инстансов должен выдать `double_cpu/dense: 2, 4, 6` для плотного тензора и `double_cpu/column: 6, -4, 1` для среза. Сохранить журнал с путём загруженной библиотеки и кодом завершения. [CPU-конфигурация](../../examples/project/inference/config.toml)

#### 2.3.1. Проверка CPU на Orin NX

- [x] Orin NX — выполнить CPU-пример и сохранить журнал.

15 декабря запуск из `/opt/spore/examples/project/inference` открыл CPU ORT 1.23.2. Каждый из двух инстансов выдал `dense: 2, 4, 6` и `column: 6, -4, 1`. Оба инстанса завершились, код процесса — 0. Журнал и код выхода сохранены в `cpu.log` и `cpu.exit` в каталоге отчёта из 2.1.5.2.

Во время приёмки обе службы рабочей камеры сохранили PID и время запуска. После проверки в каталоге `recordings/annotated/` появился свежий непустой MP4. Состояние зафиксировано в `services-before.txt`, `services-after.txt` и `recording-check.txt` того же отчёта.

#### 2.3.2. Проверка CPU на Xavier NX

- [ ] Xavier NX — выполнить CPU-пример и сохранить журнал.

## 3. Подготовить GPU-инференс

Spore динамически загружает одну ORT на процесс. Текущая версия Spore запрашивает C API 23. Для приёмки на Xavier сначала выполнить задачи 2.4.9.1–2.4.9.2 и собрать ARM64-бинарник с минимальным C API 19. Комплект для CPU и комплект для CUDA проверяем в отдельных запусках с абсолютным `ORT_DYLIB_PATH`. [Переход на API 19](inference.md#ort-api-19) · [Загрузчик](../../crates/inference/src/onnx/library.rs)

### 3.1. Orin NX — собрать первый GPU-комплект

#### 3.1.1. Выбрать версию ORT для JetPack 7.2

- [x] Начать с ORT `v1.27.0` как кандидата: официальная матрица указывает CUDA 13.0 и cuDNN 9.x для этой ветки, на плате установлены CUDA 13.2 и cuDNN 9. В проверенном релизе готовый Linux-архив GPU для CUDA 13 выпущен для x64. Для Orin подготовить shared-сборку AArch64 под JetPack 7.2 с ядрами для `sm_87`. Совместимость с конкретной платой подтвердит прогон из 3.3. [Матрица CUDA EP](https://onnxruntime.ai/docs/execution-providers/CUDA-ExecutionProvider.html#requirements) · [Артефакты v1.27.0](https://github.com/microsoft/onnxruntime/releases/expanded_assets/v1.27.0)

На Orin выбрана ORT `v1.27.0`, Git SHA `8f0278c77bf44b0cc83c098c6c722b92a36ac4b5`. Источники с подмодулями находятся в `~/.cache/spore/onnxruntime-1.27.0`.

#### 3.1.2. Собрать ORT с CUDA на Orin NX

- [x] На самом Orin NX с установленной CUDA 13.2 и заголовками cuDNN 9 получить исходники выбранного тега и его подмодули. Для `v1.27.0` нужен CMake ≥ 3.28. Проверить путь к `nvcc`. В `CUDNN_ROOT` задать префикс установки заголовков и библиотек cuDNN в среде сборки. Пример команды из корня исходников ORT приведён ниже. Параллелизм ограничен для первой сборки с 15 GiB RAM. [Сборка CUDA EP](https://onnxruntime.ai/docs/build/eps.html#cuda) · [Требование к CMake](https://github.com/microsoft/onnxruntime/blob/v1.27.0/cmake/CMakeLists.txt)

Для установленного на Orin пакета `cuda-cccl-13-2 13.2.75-1` перед сборкой подготовить частную копию двух заголовков. Путь к ней понадобится и при возобновлении Ninja в новой оболочке. [Патч для CUDA 13.2](jetson/cccl-13.2.patch)

```sh
set -e
overlay="$HOME/.cache/spore/cccl-13.2.75-spore/include"
mkdir -p "$overlay"
(cd /usr/local/cuda-13.2/include/cccl && cp --parents cub/device/device_transform.cuh cub/device/dispatch/tuning/tuning_transform.cuh "$overlay")
patch -d "$overlay" -p1 < /opt/spore/docs/ai/jetson/cccl-13.2.patch
export NVCC_PREPEND_FLAGS="-I$overlay"
```

```sh
export CUDNN_ROOT=/usr
export CUDACXX=/usr/local/cuda-13.2/bin/nvcc
./build.sh --config Release --build_shared_lib --use_cuda \
  --cuda_home /usr/local/cuda-13.2 --cudnn_home "${CUDNN_ROOT:?}" \
  --cmake_generator Ninja \
  --cmake_extra_defines CMAKE_CUDA_ARCHITECTURES=87 onnxruntime_BUILD_UNIT_TESTS=OFF \
  --parallel 2 --nvcc_threads 1 --skip_tests
```

На Orin с пакетом `cuda-cccl-13-2 13.2.75-1` первая сборка остановилась на `bias_softmax_impl.cu`. Host-компилятор отклонил объявление специализации `proclaims_copyable_arguments` в `cub/device/device_transform.cuh`. Для продолжения две затронутые специализации объявлены внутри пространства имён CUDA в частной копии заголовков CUB. NVCC находит эти копии через `NVCC_PREPEND_FLAGS="-I$out/include"`, где `out` — каталог прогона. Исходный журнал — `~/.local/state/spore/orin/ort-build-detached.log`. [Исправление NVIDIA для CCCL 3.2](https://github.com/NVIDIA/cccl/pull/8841)

В каталоге прогона сохранены `cccl.patch`, хеши исходных и исправленных заголовков в `cccl.sha256`, команды сборки в `build.sh` и журнал Ninja в `build.log`. Служба `spore-ort3-Qr9bCFQf-v2` успешно скомпилировала проблемный объект (отметка `probe.ok`) и выполнила 46 из 566 операций с двумя параллельными задачами. Журнал этого прогона сохранён в `build-j2.log`.

**Контрольная точка 15 декабря, 08:52 МСК.** После остановки сервисов камеры сборка продолжена в том же каталоге Ninja службой `spore-ort3-Qr9bCFQf-j8`. Команды компиляции и SHA-256 ранее собранного `bias_softmax_impl.cu.o` сверены до и после перезапуска. Ninja запланировал только оставшиеся 520 операций и выполнил ещё 24. В работе одновременно наблюдались три компиляции CUDA и пять C++.

Общий лимит — восемь задач, для CUDA выделен пул из трёх. На плате 15 ГиБ RAM. Для службы заданы `MemoryHigh=11G` и `MemoryMax=13G`. Если ядро завершит процесс сборки из-за нехватки памяти внутри этой группы, `build-parallel.sh` повторит сборку с четырьмя, затем при необходимости с двумя задачами. `run-parallel.sh` запускает упаковку и приёмку только после успешной сборки. Текущий журнал — `build.log`, контрольная точка — `checkpoint-j8.txt`.

Состояние при следующем подключении к Orin покажут команды ниже.

```sh
out="$HOME/.local/state/spore/orin/part3-ort127-Qr9bCFQf"
tail -n 4 "$out/build.log"
for step in build accept; do
  if test -f "$out/$step.exit"; then echo "$step: $(cat "$out/$step.exit")"; else echo "$step: ожидается результат"; fi
done
tail -n 4 "$out/accept.log"
```

Сборка завершилась в 10:12:50 МСК, приёмка — в 10:13:02. В `build.exit` и `accept.exit` записан код 0. Итоговая строка в `accept.log` — `GPU acceptance passed`.

#### 3.1.3. Упаковать и установить GPU-комплект

- [x] На Orin упаковать библиотеки из одной сборки с относительными ссылками в `onnxruntime-1.27.0-jp7.2-sm87/lib/`. Включить `libonnxruntime.so.1`, его целевой файл и обе библиотеки провайдеров из 2.2. Создать архив `onnxruntime-1.27.0-jp7.2-sm87.tgz`, сохранить его SHA-256, тег и опции сборки. Установить комплект на Orin по шагу 2.2 и перейти к проверке 3.3.

На Orin установлен `~/.local/opt/spore-ort/onnxruntime-1.27.0-jp7.2-sm87/lib/libonnxruntime.so.1`. Архив `onnxruntime-1.27.0-jp7.2-sm87.tgz` находится в каталоге прогона. Его SHA-256 — `423a89867992dccf6b4b9c26ae8092320a5780f4d8dd2c4e439198a519230927`. Хеш архива и суммы трёх установленных библиотек повторно сверены.

### 3.2. Xavier NX — проверить установленную ORT 1.19.2 со Spore

#### 3.2.1. Проверка ORT через C API 19

- [x] На Xavier NX отдельный вызов C API 19 с ORT 1.19.2 дал `[2, 4, 6]` для `double.onnx` на CPU и CUDA. На GPU переход на CPU был отключён. Проверенный комплект соответствует установленным CUDA 11.8 и cuDNN 8.6. [Матрица CUDA 11.x](https://onnxruntime.ai/docs/execution-providers/CUDA-ExecutionProvider.html#cuda-11x)

#### 3.2.2. Запустить Spore с ORT 1.19.2

- [ ] После перехода Spore на C API 19 повторить сборку на Xavier по пункту 2.1.3.2. Для нового бинарника задать `export ORT_DYLIB_PATH="$HOME/onnxruntime/build/Linux/Release/libonnxruntime.so.1.19.2"`. Выполнить проверку CPU из 2.3, затем проверки CUDA из 3.3 и сквозной сценарий с YOLO из раздела 4.

#### 3.2.3. Проверить тот же бинарник с ORT 1.32.0 на CPU

- [ ] Запустить тот же бинарник в новом процессе с официальной ARM64 CPU-библиотекой ORT 1.32.0, установленной по схеме 2.2. Повторить проверку из 2.3. Сохранить хеш бинарника и журналы обоих запусков. [Матрица приёмки Spore](inference.md#ort-api-19)

#### 3.2.4. Упаковать ORT для Xavier NX

- [ ] Для поставки упаковать проверенную ORT 1.19.2 и её библиотеки провайдеров из одного каталога сборки по схеме 2.2. Указать в имени комплекта версию ORT, `jp5.1.6` и `sm72` и сохранить SHA-256 архива.

### 3.3. Проверить вычисления на CUDA

Отметки ниже относятся к Orin. В `inference/cuda.log` оба провайдера вернули `2, 4, 6` и `6, -4, 1`. Проверка ORT-профиля подтвердила два выполнения `Mul` на `CUDAExecutionProvider`. Для `device_id=1` процесс завершился с кодом 1 до старта инстансов. Проверки Xavier отложены по 3.2.

#### 3.3.1. Сверить результаты на CPU и GPU

- [x] Из `/opt/spore/examples/project/inference` с выбранной GPU-библиотекой выполнить `spore serve --config cuda.toml`. Группы CPU и GPU должны выдать одинаковые результаты для плотного входа и среза из раздела 2. В журнале проверить путь к ORT, имя `double_gpu` и `device_id=0`. [Конфигурация CPU и CUDA](../../examples/project/inference/cuda.toml)

#### 3.3.2. Подтвердить выполнение Mul на GPU по профилю

- [x] Создать рядом копию конфига `profile.toml`, указать в секции `double_gpu` файл `./model/double-profile.onnx` и выполнить `ORT_LOAD_CONFIG_FROM_MODEL=1 spore serve --config profile.toml` из доступного для записи каталога. В новом ORT-профиле проверить два события `double_values_kernel_time` категории `Node`, у обоих ожидаются `args.op_name = Mul` и `args.provider = CUDAExecutionProvider`. Это подтверждает место выполнения обоих вычислений.

#### 3.3.3. Проверить ошибку для отсутствующего устройства

- [x] В отдельной копии `cuda.toml` установить GPU-модели `device_id = 1` при одном видимом устройстве, обеим группам — `min = 0`. Приёмка — ненулевой код завершения, диагностика недоступного устройства с именем модели до запуска инстансов. Сохранить конфиги, профиль и журналы. Проверки приведены явно, поскольку текущий `verify_cuda.py` загружает по имени `libcudart.so.12` и `libcudnn.so.9`, а также вызывает `nvidia-smi`. На Orin установлен другой CUDA Runtime, на Xavier отличаются обе библиотеки. [Проверочный скрипт](../../examples/project/inference/verify_cuda.py)

## 4. Проверить поток RTSP и запись

### 4.1. Подготовить FFmpeg на хосте Spore

- [ ] Разместить `ffmpeg` и `ffprobe` для соответствующей версии Ubuntu в `PATH` службы. Проверить RTSP по TCP, декодирование в RGB24/PPM с параметрами `-fps_mode passthrough -noautoscale` и наличие кодировщика `libx264`. На Xavier особенно важно проверить эти опции: если пакет из репозитория Ubuntu 20.04 их не предоставляет, подготовить более новую сборку FFmpeg для его ABI. Контейнер виртуальной камеры запускает собственный FFmpeg. [Захват в Spore](../../crates/media/src/grabber.rs) · [Кодирование в Spore](../../crates/media/src/recorder.rs)

**Orin NX — выполнено.** Пакет FFmpeg 8.0.1 из репозитория NVIDIA на этой плате не предоставляет нужные RTSP-опции и `libx264`. Для Spore распакован пакет Ubuntu Noble `ffmpeg=7:6.1.1-3ubuntu5` в `~/.local/opt/spore-ffmpeg-6.1.1-3ubuntu5`, установлены `libavdevice60`, `libavfilter9` и `libpostproc57`. Служба использует копии этих `ffmpeg` и `ffprobe` из каталога релиза. Проверены RTSP/TCP, выдача P6 RGB24 и наличие `libx264`.

### 4.2. Развернуть MediaMTX и SurrealDB и проверить тестовый источник

- [x] **Orin NX.** Разместить общий `examples/compose.yaml` в `/opt/nvp/compose.yaml`, а входной ролик в `/opt/nvp/asset/media/person-bicycle-car-detection.mp4`. Служба `spore-orin-mediamtx.service` запускает сервисы `mediamtx` и `surrealdb` из этого каталога и ожидает их готовности. Отдельный профиль `camera` нужен на время теста. [Центральный Compose](../../examples/compose.yaml)

Настройки хоста находятся в `/opt/nvp/.env` (владелец `root`, режим `0600`). Имя Compose-проекта — `spore-orin`. Локальные клиенты используют `127.0.0.1:8554` и `127.0.0.1:8000`. На плату дополнительно установлен `/opt/nvp/compose.override.yaml` из репозитория. Он публикует RTSP/TCP на LAN-адресе `192.168.88.249:8554`. Чтение доступно по сети, публикация разрешена с loopback и из подсети проекта Docker (`172.19.0.0/16` на этой плате). При смене подсети обновить список разрешённых адресов издателей. SurrealDB слушает только loopback. [Настройки Compose для Orin](jetson/compose.orin.yaml)

Для записи включён `SPORE_RECORD_ANNOTATED=yes`, а `SPORE_RECORDINGS_DIR` указывает на `/home/nvp/.local/share/spore/recordings`. MediaMTX хранит новые сегменты 24 часа. Пароль SurrealDB задан через `SURREAL_PASS`, данные SurrealKV находятся в именованном томе `spore-orin_surrealdb-data`. На плате проверены статус `healthy` и ответ `4` на авторизованный запрос `RETURN 2 + 2;`.

```sh
cd /opt/nvp
sudo systemctl start spore-orin-mediamtx.service
sudo docker compose ps
sudo docker compose --profile camera up -d camera   # на время проверки ролика
```

Для Orin проверены образы `arm64`. Digest MediaMTX — `sha256:6f34ff2cb70de9822abf090b51e9a99cebf90f763b764e2364931df9cc27219a`, камеры с FFmpeg — `sha256:60dfca38d79bdf40b608011396ef4f0ed8435c8d5419d99776dee0d0964d180e`, SurrealDB v4.1.0 — `sha256:815b6c5014bba3d4056cceae3f2cd5bfe0264fb55033ee2298978a190b91d56e`.

Для просмотра обработанного потока с другой машины в LAN использовать команду ниже, пока Spore публикует кадры. Для тестовой камеры путь — `/camera`, он доступен при запущенном профиле `camera`. Оба пути проверены с рабочей станции через `ffprobe`.

```sh
ffplay -rtsp_transport tcp rtsp://192.168.88.249:8554/annotated
```

- [ ] **Xavier NX.** Для публикации на Orin с Xavier использовать SSH-туннель. Для каждой платы запускать своего издателя `/annotated` по очереди.

```sh
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:8554:127.0.0.1:8554 nvp@192.168.88.249
```

### 4.3. Проверить публикацию обработанного потока

- [x] **Orin NX.** На плате в `/opt/nvp/project/simple-va/` находятся `src/{capture,annotate,yolo}.js`, `config.toml` и `asset/yolo26n.onnx`. JS-файлы совпадают с исходниками примера. В установленном TOML для `yolo` выбраны `provider = "cuda"` и `device_id = 0`. Вход — `rtsp://127.0.0.1:8554/camera`, выход — `rtsp://127.0.0.1:8554/annotated`. [Исходная конфигурация](../../examples/project/simple-va/config.toml) · [Модули](../../examples/project/simple-va/src)

Для повторения запустить тестовую камеру по 4.2, затем выполнить от пользователя `nvp`:

```sh
cd /opt/nvp/project/simple-va
PATH="$HOME/.local/opt/spore/current/bin:$PATH" \
ORT_DYLIB_PATH="$HOME/.local/opt/spore-ort/onnxruntime-1.27.0-jp7.2-sm87/lib/libonnxruntime.so.1" \
    /opt/spore/target/release/spore serve --config config.toml
```

В GPU-прогоне `ffprobe` прочитал вход и выход по RTSP/TCP. Поток `/annotated` — H.264, 768×432, 12 кадров/с. В журнале есть загрузка YOLO на CUDA и строка `frame=180 person=1 car=1`. После прогона остановить Spore и выполнить `sudo docker compose --profile camera stop camera` из `/opt/nvp`.

- [ ] **Xavier NX.** После 3.2 повторить проверку публикации с GPU-комплектом этой платы.

**Orin NX, CPU — выполнено.** С тестовым и рабочим источниками YOLO опубликовал кадры 1 и 60. `ffprobe` прочитал оба потока `/annotated`. Результаты находятся на плате в `~/.local/state/spore/orin/`.

### 4.4. Принять запись и переключиться на рабочую камеру

- [x] **Orin NX, тестовый ролик на GPU.** MediaMTX записал два MP4 в `recordings/annotated/`. Закрытый сегмент прочитан через `ffprobe` и декодирован FFmpeg. На сохранённом кадре видны рамки и подписи `person` и `car`. В каталоге отчёта сохранены `frame180.jpg`, `segment.json` и `demo.log`.
- [x] **Orin NX, локализация сбоя остановки.** В первом тесте получены `corrupted double-linked list` и таймаут. С параметрами рабочей службы (`KillMode=mixed`, SIGINT, таймаут 45 с) процесс также аварийно завершился на тестовом и рабочем источниках. На публичном ролике при SIGINT основному процессу стек показал вызов `free` из финализатора `libnvidia-gpucomp.so.595.78` во время выхода из программы, затем SIGABRT. Стек сохранён в `~/.local/state/spore/orin/stop-demo-hiAtXqYg/stop-functions.txt`. Место исходного повреждения памяти не установлено.
- [x] **Orin NX, штатная остановка на GPU, 16 декабря 2026 года.** В ревизии `56c4cd1` JS-объект модели хранит слабую ссылку на нативную сессию. После завершения инстансов и работников Tokio бинарник явно освобождает окружение `ort` 2.0.0-rc.15. На публичном ролике три прогона кандидата и два прогона финального бинарника завершились по SIGINT с результатом systemd `success exited 0`. В каждом прогоне опубликовано не менее 180 кадров, дочерние процессы завершились, последний H.264 MP4 полностью декодирован. Вариант только со слабой ссылкой приёмку остановки не прошёл. Отчёт на Orin — `~/.local/state/spore/orin/gpu-shutdown-H4fmNOaW/`, каталоги `owned-env/` и `final-stream/`. [Владение сессией](../../crates/runtime/src/bindings/model.rs) · [Завершение процесса](../../crates/spore/src/main.rs)
- [x] **Orin NX, восстановление RTSP с рабочей камеры на GPU.** Во временной службе использован приватный конфиг. После завершения дочернего FFmpeg-декодера тот же процесс Spore продолжил публикацию. Счётчик вырос с 60 до 180 за 9 секунд. Камера всё время оставалась доступной. С рабочей станции через LAN прочитан обработанный поток H.264, 1920×1080. Результаты — `reconnect.txt` и `annotated.json` в `~/.local/state/spore/orin/part4-lan-46d09OHA/`.
- [ ] **Xavier NX.** Проверить запись тестового и рабочего источников после 4.3. [Порядок запуска](../../examples/project/simple-va/README.md)

На тестовой записи проверены рамки и подписи `person` и `car`; образец сохранён на Orin в `~/.local/state/spore/orin/evidence/demo-sample.mp4`. Рабочая камера прошла авторизацию с платы, передаёт H.264 1920×1080 при 25 кадрах/с. Обработанный поток и закрытый MP4 имеют разрешение 1920×1080. Конфигурации с адресом камеры находятся в `~/.config/spore/orin/` и имеют права `0600`.

Восстановление проверено на CPU. На Orin завершили только дочерний FFmpeg-декодер рабочего входа. Служба с тем же PID открыла новое RTSP-соединение и продвинула счётчик с 3120 до 3240 за 26 с. Камера всё это время была доступна. Подробности — `receiver-reconnect-cpu.json` в каталоге отчёта.

**Ограничение исходной CPU-сборки.** При `output_fps = 12` RTSP Recorder присваивал кадрам метки времени с фиксированным шагом. Когда обработка на CPU шла медленнее, MediaMTX регистрировал `detected drift between recording duration and absolute time` и досрочно закрывал сегменты. Длительность таких MP4 расходилась с реальным интервалом съёмки. Новая GPU-сборка проверена в разделе 4.5.2.

### 4.5. Измерить производительность

- [x] **Orin NX, рабочая камера.** Прогон 15 декабря с YOLO26n на CUDA, программными декодером и кодировщиком FFmpeg. Вход — 1920×1080 при 25 кадрах/с. Отчёт на плате — `~/.local/state/spore/orin/part4-lan-46d09OHA/`, итоговые значения — `metrics.json`.

| Показатель | Результат |
|---|---|
| Публикация | Счётчик с 180 до 28 740 за 1802 с, **15,85 кадра/с** |
| CPU платы | В среднем 40,8% по ядрам, максимум по выборкам 46,6% |
| GPU платы | В среднем 46,7%, максимум 98,6% по 221 выборке за последние 18 мин 20 с |
| RAM и температура платы | 2798–3759 МиБ занято, максимум `tj` 57,5 °C |
| Запись | 269 сегментов с началом в интервале замера, 2,71 ГБ. При том же расходе — около 130 ГБ за 24 часа |

CPU, RAM и температура собраны `tegrastats` раз в 5 с. Загрузка GPU получена из `/sys/devices/platform/bus@0/17000000.gpu/load`. Закрытый сегмент H.264 1920×1080 полностью декодирован FFmpeg на Orin. [Интерфейс счётчика NVIDIA](https://docs.nvidia.com/jetson/archives/r36.4.3/DeveloperGuide/SD/Clocks.html)

Скорость обработки превышает заданные для архива 12 кадров/с, при этом часть из 25 входных кадров пропускается. За интервал MediaMTX 100 раз сообщил о расхождении временных меток. Один поток на 12 кадров/с укладывается в измеренную производительность. Для обработки всех 25 кадров/с потребуется отдельный замер затрат на декодирование, инференс и кодирование перед выбором аппаратного кодека. [Настройка канала и частоты записи](../../examples/project/simple-va/config.toml)

- [ ] **Xavier NX.** Повторить замер после приёмки GPU на этой плате.

#### 4.5.1. Причина растущей задержки `/annotated` на Orin

- [x] Сопоставлены метки показа кадров (PTS) и монотонное время при одновременном чтении исходного и обработанного RTSP по TCP. Первые 5 с каждого подключения исключены. В каждом контрольном прогоне работал один процесс Spore с инстансами `camera` и `publisher`, той же камерой, моделью и CUDA. Числовые логи, диагностические JS и результаты — в `~/.local/state/spore/orin/latency-djJMaaZw/`.

| Поток | Реальное время | Прирост PTS | Получено кадров/с |
|---|---:|---:|---:|
| Камера напрямую | 44,99 с | 45,00 с | 25,00 |
| Обычный `/annotated`, запись включена | 45,05 с | 59,92 с | 15,96 |
| Диагностический RTSP без записи MP4 | 65,04 с | 87,75 с | 16,19 |
| Тот же путь, отбор кадров перед YOLO на 12 кадров/с | 64,96 с | 65,00 с | 12,01 |

После возврата обычного `/annotated` два клиента на Orin одновременно декодировали камеру и обработанный RTSP по мере поступления. По движению в изображении сопоставлены 248 из 320 выборок, шаг сравнения 125 мс. Разница прихода одного и того же события имела медиану 0,51 с и оставалась около 0,51 с в трёх последовательных окнах. Это измерение включает приём и декодирование обоими клиентами. Оно начинается с прямого RTSP камеры и заканчивается до показа на мониторе.

Затем клиент `/annotated` выдавал кадры согласно PTS через фильтр FFmpeg `realtime`. Проверка по содержимому дала 170 уверенных совпадений из 262. Медианное отставание от прямой камеры выросло с **7,6 с** в окне 19–32 с после начала замера до **12,4 с** в окне 32–45 с и **14,4 с** в окне 45–59 с. В этом опыте рост появился при планировании показа кадров по PTS. Поведение конкретного плеера зависит в том числе от того, сбрасывает ли он накопившиеся кадры. [Фильтр FFmpeg realtime](https://ffmpeg.org/ffmpeg-filters.html#realtime_002c-arealtime)

В исходной реализации захват передавал Spore пиксели через PPM без исходных PTS камеры. RTSP Recorder отправлял FFmpeg сырые RGB-кадры через pipe с `-framerate 12`. Каждый записанный кадр продвигал метку на 1/12 с независимо от фактического интервала. При 15,96 кадра/с шкала видео за минуту уходила вперёд на 19,8 с. Клиент, соблюдающий эти метки, мог накапливать очередь воспроизведения. Длительность сегмента MediaMTX 10 с относится к архиву. На пути без архива эффект повторился. [Захват PPM](../../crates/media/src/grabber.rs) · [FFmpeg rawvideo](https://ffmpeg.org/ffmpeg-formats.html#rawvideo) · [Запись MediaMTX](https://github.com/bluenviron/mediamtx/blob/main/docs/2-features/08-record.md)

В контрольном прогоне без ограничения частоты каждому кадру после `grab()` присвоены номер и время. Из 1685 последовательных кадров 1090 обработаны и 595 вытеснены из очереди. Захват шёл со скоростью 25,01 кадра/с. Политика `drop` при `capacity = 1` оставляет в очереди последний кадр. Темп вызова `record()` определяет цикл обработчика. [Реализация канала](../../crates/channel/src/channel.rs)

| Этап по часам JS, мс | Медиана | P95 |
|---|---:|---:|
| Вызов `frames.send()` с подготовкой сообщения | 0 | 1 |
| От возврата `grab()` до получения сообщения издателем | 19 | 40 |
| Подготовка входа YOLO (`toLetterboxTensor`) | 19 | 23 |
| `await model.run()`, включая передачу результатов | 32 | 34 |
| Разбор детекций | 1 | 2 |
| Canvas, рамки, подписи и `commit()` | 2 | 4 |
| `await recorder.record()` до возврата из записи в pipe | 7 | 9 |
| Всего от возврата `grab()` до возврата `record()` | 81 | 102 |

Один ограничитель частоты устранил дрейф в контрольном прогоне при достаточной производительности. Чтобы сохранить длительность видео и при пропусках кадров, в развёрнутую сборку вошла передача времени захвата в энкодер.

#### 4.5.2. Проверить отбор кадров и время воспроизведения после исправления

- [x] **Orin NX, рабочая камера.** Пример берёт свежий кадр перед подготовкой тензора YOLO, до 12 кадров/с. RTSP Grabber ставит монотонную метку при получении декодированного кадра на плате. Она проходит через канал и Canvas до Recorder. Recorder передаёт FFmpeg индивидуальные PTS с шагом шкалы 1/90 000 с. [Отбор перед YOLO](../../examples/project/simple-va/src/annotate.js) · [Метки RTSP Recorder](../../crates/media/src/recorder/live.rs)

| Проверка | Результат на рабочей камере |
|---|---|
| Одновременный приём по RTSP | Камера — 25,00 кадра/с. На `/annotated` получен 891 кадр, 11,87 кадра/с. За 75,006 с реального времени обработанный поток продвинулся на 75,007 с по PTS. |
| Задержка при воспроизведении по PTS | В тех же окнах 19–32, 32–45 и 45–59 с медианы составили 0,74, 0,71 и 0,73 с. Всего 121 уверенное совпадение по содержимому, шаг выборки 125 мс. |
| Запись и доступ из LAN | MediaMTX за время замера выдал 0 предупреждений о дрейфе. Закрытый MP4 длительностью 10,085 с полностью декодирован. В нём 120 кадров с возрастающими PTS и интервалами 23–194 мс. С рабочей станции прочитан H.264 1920×1080. |

Релиз службы `spore-simple-va` находится в `~/.local/opt/spore/releases/6e99787-cuda-onnxruntime-1.27.0-jp7.2-sm87-live-c9525770/`. Отчёт на Orin — `~/.local/state/spore/orin/live-pts-KG0FfWC8/`. Результаты сохранены в `final-packets.json`, `visual-playback.json` и `final-segment.json`. Для повторного замера доступен поток `rtsp://192.168.88.249:8554/annotated`.

#### 4.5.3. Сравнить длительный просмотр камеры и `/annotated` в двух окнах ffplay

15 декабря оператор наблюдал рост отставания на 2–3 с за пять минут. Для повторной проверки служба продолжала работать с релизом из 4.5.2. На Orin сравнивали онлайн-потоки по TCP. На рабочей станции через Wi-Fi сравнивали уже показанные кадры двух окон ffplay 8.0.1. В обоих случаях искали одно и то же движение, шаг выборки 125 мс. Числовой отчёт на Orin — `~/.local/state/spore/orin/slow-lag-7R1m9K2E/`.

| Точка измерения | Результат |
|---|---|
| RTSP на Orin | За 599,988 с обработанный поток продвинулся по PTS на 600,010 с, средняя частота 11,80 кадра/с. Камера за 599,967 с продвинулась на 599,920 с при 25,00 кадра/с. |
| Одно и то же движение на Orin при декодировании по мере поступления | Медианы 0,638, 0,641 и 0,642 с в начале, середине и конце 6,5-минутного прогона. По трём окнам получено 90, 181 и 142 уверенных совпадения. |
| Два обычных ffplay на рабочей станции | Медианы по минутным замерам — 6,50 → 6,13 → 5,63 → 5,25 → 4,75 → 7,75 с. К концу шестой минуты очередь видео ffplay достигала 7,8 МиБ. После повторного открытия только `/annotated` медиана составила 3,00 с по 137 совпадениям. Окно камеры оставалось открытым. |
| Нагрузка на сеть | Камера — 2,8 Мбит/с за 20 с. Семь закрытых сегментов `/annotated` — 9,7–11,9 Мбит/с. На интервалах по 250 мс у обработанного потока P95 составил 27,6 Мбит/с, максимум 31,2 Мбит/с. Медианный размер ключевого кадра — 690 КБ. |

Ещё до подключения диагностических клиентов MediaMTX 45 раз сообщил `reader is too slow` для одного TCP-сеанса рабочей станции. За шестиминутный сеанс с обычным ffplay предупреждение появилось 142 раза. Это означает, что заполнилась исходящая очередь данного читателя. В 52 выборках по этому соединению очередь отправки TCP достигала 2,23 МБ, медианный RTT — 96 мс, максимальный — 1531 мс. С запуска рабочей сборки до конца проверки двух окон предупреждений о дрейфе записи было 0. [Описание исходящей очереди MediaMTX](https://github.com/bluenviron/mediamtx/blob/main/docs/2-features/27-decrease-packet-loss.md)

Политика `drop` у канала `frames` действует между захватом и YOLO. После публикации у каждого клиента свои очереди TCP и плеера. При сравнении двух окон каждый ffplay также ведёт собственные часы показа. [Синхронизация ffplay](https://ffmpeg.org/doxygen/8.0/ffplay_8c_source.html#l01466)

Для проверки битрейта отдельный FFmpeg на Orin повторно кодировал рабочий `/annotated` с целевыми 3,5 Мбит/с, максимумом 4 Мбит/с и буфером VBV 750 кбит. Оба варианта смотрели поочерёдно через один SSH-туннель, сохраняя окно прямой камеры. При 1920×1080 и 12 кадрах/с фактический средний битрейт снизился до 3,3 Мбит/с, медианный ключевой кадр — до 84 КБ. У ограниченного потока медианы отставания по движению составили 2,88 → 2,75 → 4,50 → 4,63 → 11,63 с. Тест включал повторное кодирование и туннель. Отдельный замер задержки этого кодировщика на Orin завершился без достаточного числа кадров. Ограничение непосредственно в рабочем Recorder проверено 16 декабря.

При прямом подключении к рабочему `/annotated` с `-sync video -framedrop -threads 1` и сокращённым анализом входа за два окна не удалось уверенно сопоставить движение. Эти настройки пока нельзя считать проверенным решением. Для сравнения с Wi-Fi сохранили методику и версию ffplay для проводного замера. Результаты замеров на рабочей станции сохранены на Orin в `pair-screens.json`, `rate-screens.json` и `lean-screens.json`.

**Проводной контроль 16 декабря 2026 года.** Одна рабочая станция открывала камеру и `/annotated` напрямую через Ethernet в двух окнах системного ffplay 8.0.1-3ubuntu2. Оба маршрута шли через `enp4s0u2u4`, станция и Orin согласовали 100 Мбит/с в полном дуплексе. Сравнили два последовательных прогона на одной камере с рабочим GPU-релизом `56c4cd1`. В первом Recorder использовал штатные параметры. Во втором рабочему кодировщику FFmpeg для `/annotated` передали `-b:v 3500k -maxrate 4000k -bufsize 750k`. Параметры сверили у запущенного кодировщика.

В каждом прогоне раз в минуту сопоставляли движение в уже показанных кадрах с шагом 125 мс. Через 365 с заново открывали только окно `/annotated` и снимали ещё два замера. Приведённое отставание отсчитывается от окна прямой камеры на той же станции. Сеансы плеера сопоставили с журналом MediaMTX по клиентскому TCP-порту. Битрейт рассчитали по размерам видеопакетов в полностью записанных сегментах основного сеанса.

| Показатель | Штатный Recorder | Recorder с ограничением |
|---|---:|---:|
| Медиана отставания по минутам 1–6, с | 1,75 · 1,75 · 1,75 · 1,75 · 1,75 · 1,63 | 1,88 · 1,88 · 1,88 · 1,88 · 1,88 · 1,88 |
| Уверенные совпадения за шесть окон | 570 | 773 |
| Медианы после повторного открытия, с | 1,88 · 1,88 | 1,88 · 1,88 |
| Средний битрейт по 33 закрытым MP4 каждого профиля, Мбит/с | 10,72 | 3,42 |
| Битрейт на интервалах по 250 мс, P95, Мбит/с | 26,26 | 5,40 |
| Медианный размер ключевого кадра, КБ | 596 | 77 |
| Частота в архиве, кадров/с | 12,00 | 12,00 |
| Предупреждения MediaMTX `reader is too slow` за основной сеанс / после открытия нового окна | 5 / 1 | 0 / 0 |
| Наибольшая очередь отправки TCP в 71 выборке основного сеанса, КБ | 322 | 57 |
| Медианный / максимальный RTT основного сеанса, мс | 3,07 / 9,44 | 1,92 / 4,85 |

На Ethernet в обоих основных сеансах отставание за шесть минут не росло. В штатном профиле оно оставалось в пределах 1,63–1,75 с против 4,75–7,75 с в предыдущем прогоне по Wi-Fi. Сравнение между днями включает разницу сцены и релиза. В проводном сравнении ограничение снизило средний битрейт на 68 % и число предупреждений основного читателя с пяти до нуля. Показанное движение при этом не приблизилось к прямой камере. В окне прямой камеры ffplay регистрировал сообщения о потерях RTP или ошибках декодирования в обоих прогонах. Медианы рассчитаны по уверенно сопоставленным кадрам. Визуальное качество сжатия отдельно не оценивали.

После двух перезапусков исходный юнит и аргументы Recorder восстановлены. По журналу MediaMTX от остановки записи до возобновления публикации прошло 3,87 с при включении ограничения и 3,68 с при возврате. С рабочей станции декодированы 72 кадра H.264 1920×1080. Новый закрытый MP4 длительностью 11,00 с полностью декодирован, 132 кадра. Числовой отчёт на Orin — `~/.local/state/spore/orin/wired-playback-uQybbLmy/`. Сводки — `baseline/summary.json` и `limited/summary.json`, проверка восстановления — `restored.json` и `interruptions.json`.

## 5. Закрепить установку и проверить откат

### 5.1. Сохранить комплект релиза на каждой плате

- [ ] На каждой плате хранить её локально собранный бинарник, ORT, модели и JS-модули в версионированном каталоге. В манифесте релиза указать имя ветки и Git SHA из `/opt/spore`, JetPack/L4T, версии библиотек, SHA-256 файлов и принятый провайдер. Включить в релиз проверенные в 2.1.5.3 модели по путям поставляемых TOML, чтобы откат работал независимо от общего каталога загрузки. Локальный конфиг и записи хранить отдельно от релизов. Срок хранения записей задать по расходу диска из раздела 4.

- [x] **Orin NX.** CPU-комплект `bb78bcf-cpu-onnxruntime-linux-aarch64-1.23.2` и GPU-кандидат `6e99787-cuda-onnxruntime-1.27.0-jp7.2-sm87` лежат в `~/.local/opt/spore/releases/`. В GPU-комплекте сохранены бинарник, FFmpeg, ORT, модели, исходники JS, публичный конфиг `simple-va` и пример `inference/cuda.toml`. После установки проверены все 22 файла корневого манифеста `SHA256SUMS`. Из каталога комплекта обе группы примера вернули `2, 4, 6` и `6, -4, 1` с кодом выхода 0. Журнал — `release-inference.log` в отчёте 4.5.

На Orin ссылка `~/.local/opt/spore/current` указывает на `releases/56c4cd1-cuda-ort1.27.0-jp7.2-sm87`. Резервный CPU-комплект — `bb78bcf-cpu-onnxruntime-linux-aarch64-1.23.2`. Приватные TOML находятся в `~/.config/spore/orin/` с режимом `0600`. Новые записи MediaMTX хранятся в `~/.local/share/spore/recordings/annotated/` 24 часа.

### 5.2. Настроить службу systemd

- [ ] Подготовить службу systemd с явными `WorkingDirectory`, командой `spore serve --config …`, абсолютным `ORT_DYLIB_PATH` и путём к FFmpeg. Настроить запуск после готовности медиасервера, перезапуск после ошибки с задержкой и `KillSignal=SIGINT` для штатного завершения. Проверить первый опубликованный кадр и закрытие сегмента под пользователем службы. [Обработка сигнала остановки](../../crates/server/src/server.rs)

На Orin установлены системные службы `spore-orin.service` (пользователь `nvp`) и `spore-orin-mediamtx.service`. Первая читает `service.env` выбранного релиза через `~/.local/opt/spore/current`, ожидает появления RTSP-порта и запускает Spore. Для второй установлен drop-in `/etc/systemd/system/spore-orin-mediamtx.service.d/central-compose.conf`. Он задаёт рабочий каталог `/opt/nvp` и управляет сервисами `mediamtx` и `surrealdb` по 4.2. На CPU ранее подтверждены первые кадры службы и создание сегментов.

На первой контрольной перезагрузке `network-online.target` был достигнут раньше появления LAN-адреса Orin. Docker не смог привязать порт `192.168.88.249:8554`. Установить `wait-for-orin-lan.conf` в `/etc/systemd/system/spore-orin-mediamtx.service.d/` и выполнить `systemctl daemon-reload`. Служба дождётся того же локального IPv4-адреса, который указан в Compose, прежде чем запускать медиасервер. [Drop-in ожидания адреса](jetson/wait-for-orin-lan.conf) · [Привязка порта](jetson/compose.orin.yaml)

- [x] **Orin NX.** Постоянная служба включена в автозапуск. На контрольной загрузке ожидание LAN-адреса завершилось в 13:14:49 МСК, зависимости и Spore запустились к 13:14:55, первый обработанный кадр опубликован в 13:14:59. Автоматических рестартов Spore — 0. На плате работают контейнеры MediaMTX и SurrealDB. У двух ранее созданных контейнеров тестовых камер `spore-orin-camera-1` и `simple-va-camera-1` отключён перезапуск, оба остановлены.

### 5.3. Проверить перезапуск, откат и восстановление потока

- [ ] Проверить остановку и повторный старт службы, откат на предыдущий комплект Spore + ORT + модели и сохранность записей. После согласованной перезагрузки проверить возобновление потока. К отчёту по каждой плате приложить профиль принятого провайдера, измеренную скорость, пример сегмента и результат отката. На Xavier отдельно зафиксировать результат CPU и статус проверки GPU.

**Orin NX, проверка отката 16 декабря 2026 года.** На отдельном порту MediaMTX тестовая служба под `nvp` опубликовала ролик с GPU-комплектом `2c33963-cuda-ort1.27.0-sm87-metrics`. Бинарник, модели, JS и ORT в обоих комплектах проверены по манифестам (22 файла на GPU, 35 на CPU). При остановке GPU-процесса systemd записал `core-dump dumped ABRT`. Дочерние процессы завершились, последний H.264 MP4 полностью декодирован. После переключения тестовой ссылки на CPU-комплект `bb78bcf-cpu-onnxruntime-linux-aarch64-1.23.2` проверены публикация до и после перезапуска, два выхода с кодом 0 и декодирование нового сегмента. Контрольные суммы GPU-сегмента и записи рабочей камеры совпали с исходными. Отчёт на Orin — `~/.local/state/spore/orin/release-rollback-BbQFPP52/`.

- [x] **Orin NX, рабочая камера.** Принят GPU-релиз `56c4cd1-cuda-ort1.27.0-jp7.2-sm87` с SHA-256 бинарника `a014b4c3409b3275246c53543e8de1474731c5bb6e2d81f1ef414c634c31a979`. Профиль ORT подтвердил два вызова `Mul` на CUDA. Для отката остановили `spore-orin.service`, атомарно заменили ссылку `current` на CPU-комплект и запустили службу. Тем же способом вернули GPU. На каждом этапе проверены первый кадр и новый закрытый MP4. При остановке и GPU, и CPU `ExecStopPost` зафиксировал `success exited 0`, дочерние процессы завершились. Контрольные суммы записей до переключения и обоих релизов совпали после перезагрузки.

  После контрольной загрузки опубликован 181 кадр за 15,025 с (12,05 кадра/с). Пять последовательных MP4 содержали 624 кадра и полностью декодировались с возрастающими PTS и DTS. При проверке использовать `-fps_mode passthrough -enc_time_base 1:90000`, чтобы сохранить точность меток при выводе в FFmpeg `null`. При части прямых подключений из LAN наблюдались ошибки H.264 и сообщения MediaMTX о медленном читателе. В итоговой проверке со станции декодированы 24 кадра прямого RTSP и 120 кадров архивного MP4 без ошибок. Каталог отчёта на Orin — `~/.local/state/spore/orin/gpu-shutdown-H4fmNOaW/`. Профиль и образец ролика находятся в `final-inference/` и `final-stream/`, результаты рабочего отката и контрольной загрузки — в `live-verified/` и `boot-final/`.

<a id="orin-metrics"></a>

## 6. Публиковать метрики Jetson и Spore через существующий порт Prometheus

### 6.1. Установить, откуда приходят метрики Orin NX

- [x] **15 декабря 2026 года.** Со станции и с платы проверен `http://192.168.88.249:9102/metrics`. Он возвращает HTTP 200 и текст Prometheus. До переключения на самой плате порт `9103` был свободен. В Prometheus источник `Prometheus-NFS` опрашивает внешний `http://172.29.255.48:9103/metrics` с `job="siam_nvidia_metrics_1"`. Совпадение значений `process_start_time_seconds` и `tegrastats_ram_total_megabytes` подтвердило соответствие внешней цели этому Orin. Интервал и тайм-аут сбора — по 10 с.
- [x] Порт `*:9102` занимает `jetson-exporter` из deb-пакета версии `0.3.1`. Служба `jetson-exporter.service` включена в автозапуск. Юнит `/usr/lib/systemd/system/jetson-exporter.service` запускает `/usr/bin/env jetson-exporter`, его дочерний процесс — `tegrastats`. В одном ответе было 50 семейств. Десять семейств `tegrastats_*` описывают CPU, GPU, RAM, swap и температуры. Остальные относятся к самому экспортеру (`go_*`, `process_*`, `promhttp_*`).

### 6.2. Проверить агрегатор на временном порту при реализации 2.7.1

- [x] Собрать `warmans/prometheus-aggregate-exporter` из тега `v4.0.0` для `linux/arm64` и сохранить версию и SHA-256 в комплекте стенда. У этого релиза опубликованы бинарники для amd64. Подготовить отдельный юнит systemd на Orin, чтобы сбор аппаратной телеметрии продолжался при перезапуске Spore. [Релиз](https://github.com/warmans/prometheus-aggregate-exporter/releases/tag/v4.0.0) · [Сборка и параметры](https://github.com/warmans/prometheus-aggregate-exporter/blob/v4.0.0/README.md)
- [x] В конфиге стендового Spore включить `[system.metrics]` с `enabled = true`, `listen = "127.0.0.1:9091"` и `process = false`. Первым подключить реестр `system` по `/metrics`. Так семейства `process_*` продолжат описывать процесс Jetson-экспортера. Если для эксперимента нужен именованный реестр, добавить статическую цель вида `va=http://127.0.0.1:9091/metrics?registry=va` только после проверки уникальности серий и совместимости HELP/TYPE, включая служебное семейство `spore_scrape_collector_errors`. [Контракт реестров Spore](metrics.md#22-как-экспортер-выбирает-реестр)
- [x] На время проверки запустить агрегатор на `127.0.0.1:19102` с целями `jetson=http://127.0.0.1:9102/metrics` и `spore=http://127.0.0.1:9091/metrics`. Задать `-targets.label=false`, чтобы сохранить прежние наборы меток, и оставить `-targets.up=false`, чтобы существующие запросы к `up` видели одну цель. Установить `-targets.scrape.timeout` в миллисекундах с запасом сверх `collect_timeout_ms` Spore и ниже действующего `scrape_timeout` Prometheus. У агрегатора значение по умолчанию 1000 мс, у Spore сбору отводится 2000 мс. [Флаги и обработка ошибок источников в v4.0.0](https://github.com/warmans/prometheus-aggregate-exporter/blob/v4.0.0/cmd/main.go)
- [x] Сравнить прямой и объединённый ответы по именам, типам и наборам меток всех семейств Jetson. Например, у загрузки GPU нет меток, а температура различается по `block`. Проверить общий ответ через `promtool check metrics`, отсутствие новых ошибок и повторов серий. В тестовой конфигурации по очереди подставить недоступный и медленный источник Spore. Аппаратные серии должны вернуться в пределах бюджета Prometheus, а после восстановления должны снова появиться серии Spore. Рабочая камера для этой проверки может продолжать работу.

### 6.3. Передать агрегатору порт 9102 и проверить откат

- [x] Перед переключением сохранить текущий юнит и контрольную выдачу `/metrics`. Через отдельный systemd drop-in заменить `ExecStart` службы `jetson-exporter` на `/usr/bin/jetson-exporter --web.listen-address=127.0.0.1:9103`. Перед новой командой добавить в drop-in пустую строку присваивания `ExecStart=`. Этот флаг проверен в справке установленной версии.
- [x] Перезапустить аппаратный экспортер, проверить `127.0.0.1:9103/metrics`, затем запустить агрегатор с `-server.bind=:9102` и целями `jetson=http://127.0.0.1:9103/metrics,spore=http://127.0.0.1:9091/metrics`. Включить автозапуск агрегатора. Из LAN проверить общий ответ на прежнем URL. Через `ss -ltn` на плате подтвердить, что `9103` и `9091` привязаны к loopback. В существующем Prometheus дождаться двух успешных сборов подряд с прежними `job` и `instance`. Сверить график загрузки GPU до и после переключения. [Метки цели Prometheus](https://prometheus.io/docs/concepts/jobs_instances/)
- [ ] Если цель стала DOWN или пропали аппаратные серии, остановить агрегатор и выключить его автозапуск, снять созданный drop-in, выполнить `systemctl daemon-reload` и перезапустить `jetson-exporter.service`. Подтвердить прежнюю выдачу на `192.168.88.249:9102/metrics` со станции и восстановление сбора в Prometheus.

**Приёмка 15 декабря 2026 года.** В 16:35 МСК рабочий `spore-simple-va.service` перешёл на нативную сборку `d434e613ab35` (первые 12 символов SHA-256). Проверен `/annotated` — H.264, 1920×1080. Агрегатор v4.0.0 установлен в `/opt/nvp/metrics/` с тайм-аутом источника 3000 мс. Автозапуск обоих экспортеров включён. Замена бинарника камеры действует в текущем временном юните. Его прежний релиз и приватный конфиг сохранены. [Юнит агрегатора](jetson/prometheus-aggregate-exporter.service) · [Drop-in аппаратного экспортера](jetson/jetson-exporter-listen.conf)

На временном порту из 50 аппаратных семейств и 79 серий получились 51 семейство и 80 серий. С выключенным тестовым Spore агрегатор вернул все аппаратные серии за 0,11 с, с медленным — за 3,10 с. У `promtool` те же пять замечаний к единицам RAM и swap, что и при прямом опросе. Сразу после перезапуска `tegrastats` ещё не отдал частоты, загрузку ядер и температуры. После прогрева проверена выдача всех 50 исходных семейств и одной серии Spore на `9102`.

Через источник дашборда проверены шесть образцов Spore за минуту и 30 образцов загрузки GPU за пять минут, включая переключение. Минимальный `up` за эти пять минут равен 1. В Explore выбрать `Prometheus-NFS` и выполнить `spore_scrape_collector_errors{instance="172.29.255.48:9103"}`. Контрольные выдачи, журналы сборки, SHA-256 и предыдущие юниты лежат на Orin в `~/.local/state/spore/orin/metrics-271-2c9dnemX/`.

### 6.4. Проверять каждый новый набор метрик в Grafana

- [x] Для шагов 2.7.1–2.7.9 выполнены сборки через Make, проверки прямой и общей выдачи и сверка через источник Grafana. Интервалы, версии сборок и запросы приведены ниже. [План метрик](metrics.md)
- [x] **2.7.2, 15 декабря 2026 года.** В 16:50 МСК камера перешла на сборку `81dd303cc082`. На временном порту два JS-инстанса увеличили общий счётчик в `va` до 2, одноимённый счётчик в `operations` остался на 0. На рабочем потоке `/annotated` подтверждён H.264, 1920×1080. В 16:51:45 МСК источник `Prometheus-NFS` вернул шесть образцов за минуту, скорость 12 кадров/с и суммарно 734 опубликованных кадра на момент последнего scrape. В Explore использовать `rate(va_frames_total{instance="172.29.255.48:9103",stream="annotated"}[1m])`. Предыдущий camera-релиз сохранён. SHA-256, журналы и проверка двух инстансов находятся на плате в `~/.local/state/spore/orin/metrics-272-QKjX4USe/`.
- [x] **2.7.3, 15 декабря 2026 года.** На Orin сборка `95c72d012ebc` прошла проверку таймеров и локальных буферов на временном порту. С 17:07 МСК рабочая камера публикует `va_inference_seconds` через агрегатор. В 17:08:51 МСК за минуту Prometheus получил шесть образцов. Среднее время `Yolo.detect()` составило 55,3 мс, оценка p95 по корзинам — 73,4 мс, частота публикации — 12 кадров/с. За тот же интервал `up` оставался равен 1, серия загрузки GPU обновилась шесть раз. При первом подключении после переключения FFmpeg сообщил об ошибке H.264. При повторном подключении декодированы 48 кадров без ошибок. Каталог проверки на плате — `~/.local/state/spore/orin/metrics-273-pbQuprZr/`. Выбор сборки для камеры действует до перезагрузки через drop-in в `/run/systemd/system/`. [Запрос p95 для Grafana Explore](../../examples/project/simple-va/README.md)
- [x] **2.7.4, 15 декабря 2026 года.** На временном порту Orin два одновременных HTTP-сбора вернули 0 и 1 в `spore_scrape_collector_errors`. При исключении исправный gauge сохранил значение 7. При задержке callback на 1,2 с HTTP вернул частичные данные через 254 мс при бюджете 250 мс, следующий сбор вернул 0 ошибок. Также получен length-delimited protobuf. В 17:21 МСК рабочая камера перешла на сборку `3b4e0825b6f1`, поток `/annotated` подтверждён как H.264 1920×1080. В 17:31:44 МСК источник `Prometheus-NFS` за минуту получил шесть образцов JS-gauge `va_last_published_timestamp_seconds`, пять изменений между ними, максимум ошибок сбора 0, скорость 11,98 кадра/с и шесть образцов загрузки GPU. Минимальный `up` равен 1. В Explore фильтровать ряды по `instance="172.29.255.48:9103"`. Подробности приёмки находятся в `~/.local/state/spore/orin/metrics-274-h8xzzqQH/`. Текущая служба камеры временная и действует до перезагрузки платы.
- [x] **2.7.5, 16 декабря 2026 года.** На Orin собран release `72ea2d1aec68` с `metrics-push`. Оба интеграционных теста прошли. На временном Pushgateway 1.11.1 два PUT с одинаковыми `job="spore/probe"` и `path="/a/b"` сохранили независимые значения 1 и 2 в группах `system` и `va`. POST добавил третью серию со значением 3 в `va`. Затем тестовый контейнер остановлен. В 08:05 МСК камера перешла на новую сборку. При первом подключении к `/annotated` FFmpeg сообщил об ошибке макроблока H.264. При повторном подключении декодированы 48 кадров без ошибок. В 08:10:47 МСК в `Prometheus-NFS` за минуту получено шесть образцов камеры и шесть образцов GPU. Публикация шла со скоростью 12 кадров/с, минимум `up` равен 1, максимум `spore_scrape_collector_errors` равен 0. Камера отдаёт метрики через агрегатор. Отчёт на плате — `~/.local/state/spore/orin/metrics-275-bSp5Y6mf/`. Служба камеры действует до перезагрузки.
- [x] **2.7.6, 16 декабря 2026 года.** На Orin release `e04bdaf4a8c3` прошёл оба интеграционных теста. Проверка БД использовала отдельный SurrealDB 4.1.0 в памяти на временном loopback-порту. Контейнер остановлен после проверки. В 08:23 МСК рабочая камера перешла на новую сборку. Агрегатор вернул для `camera` и `publisher` по одному работающему инстансу, одному старту и нулю назначенных рестартов. Декодированы 48 кадров из `/annotated` (H.264, 1920×1080) без ошибок. В 08:24:52 МСК источник `Prometheus-NFS` подтвердил шесть образцов камеры за минуту, минимум running для каждой группы 1, частоту 12 кадров/с, минимум `up` 1 и максимум ошибок сбора 0. Запрос в Explore — `spore_instance_running{instance="172.29.255.48:9103"}`. У рабочего `simple-va` нет конфигурации БД, поэтому её серии проверены в изолированном тесте. Отчёт на плате — `~/.local/state/spore/orin/metrics-276-0Xq0i9hl/`. Служба камеры действует до перезагрузки.
- [x] **2.7.7, 16 декабря 2026 года.** На Orin через Make собран release `0ab703f257ab`. Прошли шесть тестов нативного канала и два теста runtime, включая доставку между нативным кодом и JS с перезапуском инстанса. В 09:23 МСК рабочая камера перешла на новую сборку. Агрегатор вернул для `frames` 197 принятых сообщений, 107 доставленных, 89 вытесненных и одно в очереди. Из `/annotated` декодированы 48 кадров H.264 1920×1080 без ошибок. В 09:27:46 МСК источник Grafana `Prometheus-NFS` вернул 30 образцов канала за 5 минут. Через `rate(...[5m])` получено 24,57 принятых, 19,84 доставленных и 4,64 вытесненных сообщения в секунду, максимальная наблюдаемая глубина 1. За последнюю минуту `/annotated` публиковался со скоростью 12 кадров/с, минимум `up` составил 1, ошибок сбора 0. Запрос в Explore — `rate(spore_channel_dropped_total{instance="172.29.255.48:9103",channel="frames"}[5m])`. Каталог отчёта на плате — `~/.local/state/spore/orin/metrics-277-29mSXGl1/`. Служба камеры действует до перезагрузки.
- [x] **2.7.8, 16 декабря 2026 года.** На Orin развёрнут release `20a2b41f3c1d`. За минуту до 09:45:51 МСК `Prometheus-NFS` получил шесть образцов для YOLO и шесть для GPU цели `172.29.255.48:9103`. Нативный вызов модели с `provider="cuda"` занял в среднем 33,54 мс (оценка p95 по корзинам 48,75 мс), полный `Yolo.detect()` — 55,85 мс. Частота инференса и публикации составила 12/с, минимум `up` равен 1, ошибок сбора Spore — 0. Оба entrypoint разобраны по одному разу. Из `/annotated` декодированы 48 кадров H.264 1920×1080 без ошибок. Метрики томов проверены отдельным тестом на плате, поскольку рабочая камера работает без именованного тома. Каталог отчёта — `~/.local/state/spore/orin/metrics-278-pH4PvLNL/`. Выбор сборки для камеры действует до перезагрузки. [Запросы для Grafana Explore](../../examples/project/simple-va/README.md)
- [x] **Загрузка и частота GPU на Orin, 16 декабря 2026 года.** Строка `GR3D_FREQ @[407]` содержит только частоту. Для `jetson-exporter` 0.3.1 скрипт дополняет её процентом загрузки из `/sys/class/devfreq/17000000.gpu/device/load`. Значение драйвера делится на 10 и округляется до целого процента. Для повторной установки скопировать скрипт в `/opt/nvp/metrics/tegrastats-gr3d.py` с режимом `0755`, установить drop-in в `/etc/systemd/system/jetson-exporter.service.d/spore-listen.conf`, выполнить `systemctl daemon-reload` и перезапустить `jetson-exporter`. [Шкала загрузки NVIDIA](https://docs.nvidia.com/jetson/archives/r36.4.4/DeveloperGuide/SD/Clocks.html) · [Скрипт](jetson/tegrastats-gr3d.py) · [Drop-in](jetson/jetson-exporter-listen.conf)

  При работающей камере за 26 с экспортер показал 0–99 % и 305–408 МГц. В 12:21 МСК входной декодер приостановили. В девяти последовательных секундных выборках загрузка по драйверу и экспортеру составила 0 %, частота — 306 МГц по драйверу и 305–306 МГц по экспортеру. Примерно через 10 с захват восстановился с новым декодером. После проверки общий порт `9102` отдал 99 % и 407 МГц, за 45 с опубликовано 540 кадров, 24 кадра из `/annotated` декодированы без ошибок. PID Spore сохранился. На снимке панели Grafana `GPU (GR3D) Usage` для `172.29.255.48:9103` до паузы видны обе серии, в 12:18:15 частота составила 407 МГц. Посекундные данные и журнал декодирования сохранены на Orin в `~/.local/state/spore/orin/gr3d-acceptance-zMrcEdGf/`.
- [x] **2.7.9, 16 декабря 2026 года.** Повторная сборка Make дала тот же бинарник `20a2b41f3c1d`. Во время 50-секундной паузы перед запуском камеры порт Spore был закрыт. В 09:51:15 МСК Grafana подтвердила отсутствие `va_frames_total` за 20 секунд, два образца `tegrastats_ram_used_megabytes` с изменением значения за 25 секунд и минимум `up` общего экспортера 1. В 09:52:53 МСК за предыдущую минуту поступило по шесть образцов памяти и кадров, публикация шла со скоростью 12 кадров/с, ошибок сбора Spore — 0. Из `/annotated` декодированы 48 кадров без ошибок. На отдельном порту платы пример двух реестров вернул 0 и 0 до доставки, 1 и 2 после. Временная задержка запуска снята, камера и оба экспортера активны. Отчёт на плате — `~/.local/state/spore/orin/metrics-279-zR9BIrrH/`. Для повторной проверки в Explore используйте `absent_over_time(va_frames_total{instance="172.29.255.48:9103",stream="annotated"}[20s])` и `count_over_time(tegrastats_ram_used_megabytes{instance="172.29.255.48:9103"}[25s])`.
