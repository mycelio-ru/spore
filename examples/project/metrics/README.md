# Два реестра Prometheus

Два JS-инстанса учитывают отправку и получение одного сообщения. В `system` счётчик `pipeline_events_total` учитывает отправку, в `va` одноимённый счётчик учитывает оба события. Метрики трафика канала `events` привязаны к `va`. Для запуска нужны Spore и Prometheus на одном хосте.

Из каталога примера запустите Prometheus с временным хранилищем. Его интерфейс откроется на `http://127.0.0.1:9090`. Чтобы увидеть начальные нули, дождитесь появления обоих заданий на странице Targets перед запуском Spore.

```sh
prometheus --config.file=prometheus.yml --storage.tsdb.path="$(mktemp -d)" --web.listen-address=127.0.0.1:9090
```

Во втором терминале из того же каталога выполните `spore serve` или `cargo run -- serve`. При первом запуске производитель объявляет счётчики и завершается. Через пять секунд планировщик запускает его повторно. Производитель отправляет сообщение, потребитель принимает его и выводит `va events=2, delivered=1`. Процесс остаётся доступен для запросов до Ctrl+C.

В интерфейсе Prometheus выполните запрос `pipeline_events_total`. Для `job="spore-system"` значение изменится с 0 до 1, для `job="spore-va"` — с 0 до 2. Запрос `spore_channel_delivered_total{channel="events"}` вернёт 1 в задании `spore-va`. Число запусков производителя покажет `spore_instance_starts_total{group="producer"}` в задании `spore-system`.

Те же значения можно прочитать напрямую.

```sh
curl -fsS 'http://127.0.0.1:9091/metrics'
curl -fsS 'http://127.0.0.1:9091/metrics?registry=va'
```

Для проверки сбора в памяти задайте `enabled = false` в `[system.metrics]` и перезапустите Spore. Инстансы выведут те же `va events=2, delivered=1`. Порт экспортера будет закрыт. [Конфигурация Spore](config.toml) · [Задания Prometheus](prometheus.yml)
