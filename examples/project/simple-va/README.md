# Simple VA — детекция людей и автомобилей по RTSP

Spore получает кадры RTSP-камеры через `Grabber`. Детектор YOLO26n находит людей и легковые автомобили, `Canvas` рисует рамки и подписи `person` и `car`, а `Recorder` публикует кадры в MediaMTX по RTSP/TCP. Поток можно смотреть в реальном времени. MediaMTX также сохраняет его на диске.

Для демонстрации сервис Compose `camera` запускает FFmpeg, зацикливает открытую съёмку парковки и публикует её как камеру по адресу `rtsp://127.0.0.1:8554/camera`. На видео пешеходы и машины появляются в разное время. [Исходный ролик Intel](https://github.com/intel-iot-devkit/sample-videos/blob/57978890822836f2b4743852f04f62fc511757e4/person-bicycle-car-detection.mp4)

## Подготовка

Каталог `simple-va` можно скопировать отдельно. Все команды ниже выполняются из него. Понадобятся Spore, Docker Compose и FFmpeg с `libx264`. Скрипт подготовки скачивает в `asset` ролик и веса YOLO26n, а на Linux x86_64 и aarch64 также CPU-библиотеку ONNX Runtime 1.23.2. Загрузки проверяются по SHA-256. [Экспорт YOLO26n](https://huggingface.co/josazar/yolo26n-onnx/blob/1c5ae3dbfafce0a5c9f187326dc45e1ceddcfb65/yolo26n.onnx) · [Релиз ONNX Runtime](https://github.com/microsoft/onnxruntime/releases/tag/v1.23.2)

```sh
sh prepare.sh
docker compose up -d
```

Команда `up -d` запускает медиасервер и трансляцию MP4. Исходный поток можно открыть с хоста командой `ffplay -rtsp_transport tcp rtsp://127.0.0.1:8554/camera`.

MediaMTX принимает RTSP/TCP на `127.0.0.1:8554` и записывает выходной поток `/annotated` в `recordings/annotated` сегментами fMP4 примерно по 10 секунд. [Конфигурация Compose](compose.yaml)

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

Частоту публикации показывает запрос PromQL `rate(va_frames_total{stream="annotated"}[1m])` в кадрах в секунду. Счётчик увеличивается после успешного `recorder.record()`. В примере `[system.metrics]` включает выдачу на `http://127.0.0.1:9091/metrics`.

Гистограмма `va_inference_seconds` измеряет один вызов `Yolo.detect()` от подготовки тензора до получения списка детекций. Отрисовка и запись кадра выполняются после замера. Чтобы увидеть p95 в секундах по каждому хосту, в Grafana Explore выполните запрос.

```promql
histogram_quantile(0.95, sum by (instance, le) (rate(va_inference_seconds_bucket[1m])))
```

Для среднего времени нативного вызова YOLO в миллисекундах используйте гистограмму модели. Запрос возвращает отдельный результат для каждого хоста и провайдера.

```promql
1000 * rate(spore_model_inference_duration_seconds_sum{model="yolo",result="ok"}[1m])
  / rate(spore_model_inference_duration_seconds_count{model="yolo",result="ok"}[1m])
```

На Jetson сопоставьте результат с `avg_over_time(tegrastats_gr3d_usage_percentage[1m])` для того же `instance` и той же минуты. Первый запрос показывает время вызова модели, второй — среднюю загрузку GPU всей платы в процентах. Для среднего времени полного `Yolo.detect()` используйте `1000 * rate(va_inference_seconds_sum[1m]) / rate(va_inference_seconds_count[1m])`.

`va_last_published_timestamp_seconds` возвращает время последней успешной публикации кадра в Unix-секундах. Этот gauge читается из JS при каждом сборе. В Grafana запрос `time() - va_last_published_timestamp_seconds` показывает возраст последней известной публикации. До первого кадра значение gauge равно нулю. При ошибке callback серия пропускается, а число пропусков текущего сбора доступно как `spore_scrape_collector_errors`.

Число работающих инстансов камеры и публикации показывает запрос `spore_instance_running{group=~"camera|publisher"}`. У каждой группы в этом примере ожидается значение 1.

Канал `frames` хранит один кадр. Если в момент отправки буфер занят, новый кадр вытесняет предыдущий. Среднее число таких вытеснений в секунду за пять минут видно в Grafana Explore.

```promql
rate(spore_channel_dropped_total{channel="frames"}[5m])
```

Для сравнения используйте `rate(spore_channel_accepted_total{channel="frames"}[5m])` для входящих сообщений и `rate(spore_channel_delivered_total{channel="frames"}[5m])` для сообщений, выданных потребителю. Уже после чтения модуль публикации отбирает кадры по заданной частоте, поэтому скорость публикации может быть меньше скорости доставки.

Для завершения нажмите Ctrl+C в Spore, затем выполните `docker compose down`. Сохранённые MP4 доступны в каталоге записей на хосте.

## Подключение своей камеры

Для своей камеры запустите медиасервер командой `docker compose up -d mediamtx`. При первом запуске скопируйте `config.toml` в `config.local.toml` и укажите в нём RTSP-адрес камеры в `camera_url`. С подготовленным окружением запустите Spore.

```sh
spore serve --config config.local.toml
```

В репозитории эту конфигурацию можно запустить командой `cargo run -- serve --config config.local.toml`.

Если Grabber исчерпал 25 секунд на подключение, в журнале указывается последняя распознанная причина. При `no route to host` проверьте IP камеры и доступ к ней из сети хоста Spore. Ответ камеры 401 или 403 отображается как `RTSP authentication or authorization failed`. Модуль захвата повторяет попытку до трёх раз с паузой в секунду. Издатель ждёт на канале, пока захват восстанавливается. При окончательной ошибке захвата он завершает запись.

В `min_confidence` задаётся порог детекции (по умолчанию 0.35). `output_fps` ограничивает частоту обработки: при значении 12 издатель берёт не более одного свежего кадра за каждый интервал 1/12 с и только затем запускает YOLO. Пока детектор занят, канал `frames` оставляет последний полученный кадр. В опубликованном RTSP сохраняются интервалы между моментами захвата кадров на хосте, включая пропуски при перегрузке и паузы при переподключении. [Конфигурация Spore](config.toml) · [Захват](src/capture.js) · [Детектор YOLO](src/yolo.js) · [Отрисовка и публикация](src/annotate.js)
