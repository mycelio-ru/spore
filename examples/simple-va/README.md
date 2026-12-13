# Simple VA — детекция людей и автомобилей по RTSP

Spore получает кадры RTSP-камеры через `Grabber`. Детектор YOLO26n находит людей и легковые автомобили, `Canvas` рисует рамки и подписи `person` и `car`, а `Recorder` публикует кадры в MediaMTX по RTSP/TCP. Поток можно смотреть в реальном времени. MediaMTX также сохраняет его на диске.

Для демонстрации сервис Compose `camera` запускает FFmpeg, зацикливает открытую съёмку парковки и публикует её как камеру по адресу `rtsp://127.0.0.1:8554/camera`. На видео пешеходы и машины появляются в разное время. [Исходный ролик Intel](https://github.com/intel-iot-devkit/sample-videos/blob/57978890822836f2b4743852f04f62fc511757e4/person-bicycle-car-detection.mp4)

## Подготовка

Каталог `simple-va` можно скопировать отдельно. Все команды ниже выполняются из него. Понадобятся Spore, Docker Compose и FFmpeg с `libx264`. Скрипт подготовки скачивает в `asset/` ролик и веса YOLO26n, а на Linux x86_64 и aarch64 также CPU-библиотеку ONNX Runtime 1.23.2. Загрузки проверяются по SHA-256. [Экспорт YOLO26n](https://huggingface.co/josazar/yolo26n-onnx/blob/1c5ae3dbfafce0a5c9f187326dc45e1ceddcfb65/yolo26n.onnx) · [Релиз ONNX Runtime](https://github.com/microsoft/onnxruntime/releases/tag/v1.23.2)

```sh
sh prepare.sh
docker compose up -d
```

Команда `up -d` запускает медиасервер и трансляцию MP4. Исходный поток можно открыть с хоста командой `ffplay -rtsp_transport tcp rtsp://127.0.0.1:8554/camera`.

MediaMTX принимает RTSP/TCP на `127.0.0.1:8554` и записывает выходной поток `/annotated` в `recordings/annotated/` сегментами fMP4 примерно по 10 секунд. [Конфигурация Compose](compose.yaml)

## Запуск

**Терминал 1 — Spore.** На Linux укажите подготовленную библиотеку и запустите установленный бинарник `spore` из `PATH`.

```sh
export ORT_DYLIB_PATH="$PWD/asset/onnxruntime/lib/libonnxruntime.so.1"
spore serve
```

В рабочей копии репозитория из того же каталога можно выполнить `cargo run -- serve` или `cargo run --release -- serve`. Локальная конфигурация Cargo выбирает подготовленную библиотеку. Для другой платформы или собственной сборки ONNX Runtime укажите путь к библиотеке в `ORT_DYLIB_PATH`. [Настройка Cargo](.cargo/config.toml)

**Терминал 2 — просмотр результата.** Откройте поток после появления `frame=1` в логе Spore. В логе первого и каждого 60-го опубликованного кадра указано число людей и автомобилей на этом кадре.

```sh
ffplay -rtsp_transport tcp rtsp://127.0.0.1:8554/annotated
```

Для завершения нажмите Ctrl+C в Spore, затем выполните `docker compose down`. Сохранённые MP4 доступны в каталоге записей на хосте.

## Подключение своей камеры

Для своей камеры запустите медиасервер командой `docker compose up -d mediamtx`. При первом запуске скопируйте `config.toml` в `config.local.toml` и укажите в нём RTSP-адрес камеры в `camera_url`. С подготовленным окружением запустите Spore.

```sh
spore serve --config config.local.toml
```

В репозитории эту конфигурацию можно запустить командой `cargo run -- serve --config config.local.toml`.

Если Grabber исчерпал 25 секунд на подключение, в журнале указывается последняя распознанная причина. При `no route to host` проверьте IP камеры и доступ к ней из сети хоста Spore. Ответ камеры 401 или 403 отображается как `RTSP authentication or authorization failed`. Модуль захвата повторяет попытку до трёх раз с паузой в секунду. Издатель ждёт на канале, пока захват восстанавливается. При окончательной ошибке захвата он завершает запись.

В `min_confidence` задаётся порог детекции (по умолчанию 0.35), в `output_fps` — частота кодирования результата (12 для демонстрационного ролика). Захват и обработка работают в отдельных инстансах. Когда детектор занят, канал `frames` оставляет для него последний полученный кадр. [Конфигурация Spore](config.toml) · [Захват](src/capture.js) · [Детектор YOLO](src/yolo.js) · [Отрисовка и публикация](src/annotate.js)
