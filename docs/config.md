# Конфигурация Spore в TOML

[Единый пример config.toml](config.toml) · [JS API](api.md) · [Сборка](../README.md#сборка)

Справочник текущего `spore serve`. Сервер читает [общие настройки](../crates/server/src/config.rs), затем [разрешает объявления и ссылки](../crates/server/src/config/project.rs). Будущий RPC API описан в [плане рефакторинга](ai/refactoring2.md).

## Запуск и остановка

`spore serve` принимает конфигурацию с одной секцией `[logging]`. Объявление `[[module]]` регистрирует модуль. Для запуска инстансов при старте задайте `[[instance]]` с ненулевым `min`. HTTP-обработчики могут вызывать модуль независимо от групп.

Сервер продолжает работать после завершения последнего инстанса. При исчерпании повторов он записывает в журнал группу, ID запуска и причину ошибки. Остальные группы и HTTP-обработчики продолжают работу. Если запусков и активных подсистем больше нет, при уровне `info` появляется сообщение `Runtime idle`. Оно означает отсутствие работы и само по себе не подтверждает успех инстансов.

Для штатной остановки нажмите Ctrl+C или отправьте процессу SIGINT. В скриптах дождитесь результата задачи, отправьте сигнал и ограничьте время ожидания выхода. Код 0 подтверждает штатную остановку сервера. Ошибки начальной конфигурации, потеря рабочего потока JS и аварийная остановка HTTP-слушателя приводят к ненулевому коду выхода.

## Переменные окружения и единицы измерения

Загрузчик разбирает TOML и один раз подставляет `${NAME}` внутри строковых значений. Кавычки и переводы строк из окружения остаются частью значения. Подстановка не меняет имена ключей и содержимое внешних файлов. Запись `$${NAME}` даёт буквальное `${NAME}`. Отсутствующая переменная прерывает загрузку. Пустая строка сохраняется, если поле её допускает.

```toml
[[http-client]]
id = "provider"
base_url = "https://${HOST}/v1"
timeout = "${TIMEOUT}"
max_response_size = "1MiB"
headers = { Authorization = "Bearer ${TOKEN}" }
```

После подстановки Spore проверяет тип поля. Для чисел и логических значений используйте, например, `32` и `true`. Для списка строк целиком передайте JSON-массив, например `["lookup","search"]`. В `instance.vars` и произвольных параметрах плагинов результат остаётся строкой. Так серийный номер `0007` сохраняет ведущие нули. Преобразование выполняет JS или плагин.

В полях с единицами указывайте строку с суффиксом. Для размера используйте целое число. Время и частота должны точно выражаться целым количеством миллисекунд и герц соответственно. Допустимый диапазон зависит от поля.

| Величина | Единицы | Примеры |
|---|---|---|
| Время | `ms`, `s`, `m`, `h`, `d` | `"500ms"`, `"30s"`, `"1h"` |
| Размер | `B`, `KB`, `MB`, `GB`, `TB`, `KiB`, `MiB`, `GiB`, `TiB` | `"1Ki"` и `"1KiB"` равны 1024 байтам, `"1KB"` равен 1000 байтам |
| Частота | `Hz`, `kHz`, `MHz`, `GHz` | `"48kHz"`, `"44.1kHz"` |

## Карта конфигурации

Верхний уровень содержит **21 вид повторяемых объявлений**. Внутри одного вида ключ должен быть уникальным. Для модуля это `name`, для маршрута `pipe` — `src`, для остальных — `id`. Один и тот же ID может встречаться у разных видов ресурсов.

| Раздел | Что объявляет | Основные связи |
|---|---|---|
| [`[[module]]`](#modules) | JS-модуль | Файл относительно `runtime.module_dir` |
| [`[[instance]]`](#modules) | Группу инстансов | Модуль, роли, инструменты, хуки |
| [`[[channel]]`](#channels) | Очередь или канал сигнальных блоков | JS, маршруты и порты графа |
| [`[[pipe]]`](#channels) | Направленную пересылку | Один исходный канал, один или несколько получателей |
| [`[[volume]]`](#storage) | Файловый том | Каталог на диске |
| [`[[database]]`](#storage) | Именованное подключение к БД | SurrealDB |
| [`[[model]]`](#models) | Модель ONNX, чата или эмбеддингов | Файл или HTTP-клиент |
| [`[[agent]]`](#agents) | Локального или удалённого агента | Модель или A2A, инструменты, память |
| [`[[memory]]`](#memory) | Ресурс долговременной памяти | Системная БД, модели |
| [`[[tool]]`](#tools) | Инструмент | Модуль, группа инстансов или MCP |
| [`[[mcp]]`](#tools) | Публикацию инструментов по MCP | HTTP-сервер, инструменты, клиенты |
| [`[[http-client]]`](#http) | Исходящий HTTP-клиент | Базовый URL, заголовки и лимиты |
| [`[[http-server]]`](#http) | Входящий HTTP-сервер | Адрес, модуль, маршруты и тома |
| [`[[role]]`](#access) | Именованный набор разрешений | Ресурсы и действия |
| [`[[principal]]`](#access) | Субъекта доступа | Роли, прямые разрешения и атрибуты |
| [`[[metrics]]`](#metrics) | Именованный реестр метрик | Привязки к ресурсам |
| [`[[signal-device]]`](#signal) | Источник или приёмник IQ | SoapySDR или запись SigMF |
| [`[[signal-processor]]`](#signal) | DSP-процессор | Библиотека плагина и параметры |
| [`[[audio-input]]`](#signal) | Аудиовход | Устройство захвата PCM |
| [`[[audio-output]]`](#signal) | Аудиовыход | Устройство воспроизведения PCM |
| [`[[signal-graph]]`](#signal) | Граф обработки сигналов | Порты устройств и процессоров, каналы |

**Общие секции** — `[logging]`, `[runtime]`, `[access]` и `[system.metrics]`. Только `[logging]` обязательна для серверного парсера. `[runtime.database]` задаёт одну системную БД. Настройки планировщика, хуки, маршруты HTTP и привязки памяти принадлежат конкретным объявлениям.

**Как читать примеры.** Все блоки TOML ниже можно последовательно соединить в один файл для проверки конфигурации. Это примеры значений. Значения по умолчанию указаны в пояснениях. Для запуска понадобятся реальные файлы, плагины, устройства, адреса сервисов и собственные секреты. Строки `replace-me` служат заглушками. Рабочие проекты находятся в [examples/project](../examples/project).

Повторяемые таблицы записываются как `[[...]]`. Вложенная секция относится к последнему родительскому объявлению. Ссылки на другие ресурсы могут указывать вперёд. Имена ключей чувствительны к регистру. Неизвестные ключи в некоторых секциях игнорируются, поэтому успешный разбор сам по себе не подтверждает, что опция действует.

## Общие настройки

```toml
[logging]
level = "info"

[runtime]
module_dir = "./src"
instance_threads = 2
max_temporary_agents = 32
artifact_volume = "state"
embedding_model = "vectors"
```

| Поле | Тип и значение по умолчанию | Назначение |
|---|---|---|
| `logging.level` | Строка, `""` | Фильтр логирования, например `"info"` или `"warn,runtime=debug"` |
| `runtime.module_dir` | Путь, каталог файла TOML | Корень для `module.entrypoint` |
| `runtime.instance_threads` | Целое > 0, автоматически | Число рабочих потоков JS. Автоматически берётся доступный параллелизм с ограничением по сумме `max` групп. При нулевой сумме пул пуст |
| `runtime.max_temporary_agents` | Целое ≥ 0, `32` | Лимит временных агентов |
| `runtime.artifact_volume` | ID тома, отсутствует | Общий доступный для записи том артефактов |
| `runtime.embedding_model` | ID модели, отсутствует | Модель `openai-embeddings` для памяти |
| `runtime.database` | Таблица, отсутствует | [Системная БД](#storage) для памяти и состояния агентов |

Относительные пути к томам, моделям ONNX, плагинам, SigMF и самому `module_dir` отсчитываются от каталога TOML. Только точка входа модуля разрешается относительно `module_dir`.

<a id="modules"></a>
## Модули и группы инстансов

```toml
[[module]]
name = "worker"
entrypoint = "worker.js"

[module.js]
capabilities = ["console", "instance", "channel", "tool", "websocket"]

[module.js.limits]
max_call_depth = 128
max_pending_operations = 64
max_timers = 16
max_imports = 20
max_source_size = "1MB"
execution_timeout = "30s"

[[instance]]
id = "workers"
module = "worker"
roles = ["reader"]
tools = ["lookup"]

[[instance.vars]]
input = "jobs"
batch_size = 8

[instance.js]
capabilities = ["console", "instance", "channel", "tool"]

[instance.js.limits]
max_timers = 8

[[instance.scheduler]]
min = 1
max = 2

[instance.scheduler.restart]
policy = "on_failure"
delay = "1s"
max_retries = 3

[[instance.hooks.before_start]]
module = "worker"
handler = "checkStart"
```

- `[[module]]` требует `name` и непустой `entrypoint`. Допустимы `js` и `[[module.metrics]]`. Ключ `description` из некоторых примеров отсутствует в [структуре Module](../crates/runtime/src/module.rs).
- `[[instance]]` требует `id` группы и `module` с именем объявленного модуля. Каждый запущенный инстанс получает собственный ID. Необязательны `roles`, `access`, `tools`, `hooks`, `js`, `metrics`, `vars` и `scheduler`. Список `tools` содержит уникальные ID объявленных инструментов и требует возможности `tool`.
- `[[instance.vars]]` можно повторять. Все таблицы с произвольными TOML-значениями объединяются, повтор ключа запрещён.
- `[[instance.scheduler]]` допускается один раз. Без секции `min = max = 1`. Если секция есть, обязательны оба целых `0 ≤ min ≤ max`. [Планировщик](../crates/runtime/src/scheduler.rs) создаёт `min` начальных запусков. Само указание большего `max` не включает автоматическое масштабирование.
- `restart.policy` — `"never"`, `"on_failure"` (по умолчанию) или `"always"`. Последний вариант повторяет и успешные запуски, кроме явной остановки. `delay = "1s"` и `max_retries = 3` по умолчанию, ноль допустим. Лимит повторов действует на каждый начальный запуск.

### Возможности и ограничения JS

`[module.js]` и `[instance.js]` принимают `capabilities` и `limits`. При отсутствии списка модулю доступны все возможности. Группа наследует настройки модуля и может их сузить. Пустой список отключает все опциональные возможности. Разрешения на конкретные ресурсы определяются [отдельно](#access).

Полный набор `capabilities` — `console`, `instance`, `metric`, `bytes`, `codec`, `message`, `tensor`, `image`, `canvas`, `channel`, `volume`, `database`, `http_client`, `websocket`, `audio`, `media`, `signal`, `model`, `memory`, `agent`, `tool`.

Зависимости включаются автоматически. `channel` включает `message`. Любая из `message`, `canvas`, `media` включает `image`. Возможности `image` и `model` включают `tensor`. Любая из `codec`, `message`, `database`, `http_client`, `websocket`, `audio` включает `bytes`.

| Ключ в `limits` | Формат |
|---|---|
| `max_call_depth` | Глубина вызовов > 0, иначе действует лимит движка |
| `max_pending_operations` | Число незавершённых операций > 0 |
| `max_timers` | Число таймеров > 0 |
| `max_imports` | Число импортов ≥ 0 |
| `max_source_size` | Положительный размер, например `"1MiB"` |
| `execution_timeout` | Положительная длительность, например `"5s"` |

### Хуки

Каждая точка — массив таблиц, как `[[instance.hooks.before_start]]` выше. Обязательны `module` и `handler` (имя экспортированной функции). Необязательные `capabilities` и `limits` задаются прямо в таблице хука. По умолчанию используются доступные модулю `console` и `bytes`. Если таймаут не задан и не унаследован, он равен 5 с. `background = false` по умолчанию. Для `before_*` значение `true` запрещено.

| Владелец | Допустимые имена точек |
|---|---|
| `instance.hooks` | `before_start`, `after_ready` |
| `tool.hooks` | `before_tool`, `after_tool` |
| `agent.task_hooks` | `before_run`, `after_run`, `on_pause`, `on_resume`, `on_cancel`, `before_step`, `after_step`, `before_model`, `after_model`, `before_tool`, `after_tool` |
| `agent.hooks` | Все точки `agent.task_hooks`, а также `before_start`, `after_ready`, `before_delegate`, `after_delegate`, `before_fork`, `after_fork`, `before_dispose`, `after_dispose` |

[Разбор хуков](../crates/server/src/config/hooks.rs) · [События и решения](ai/hooks.md)

<a id="channels"></a>
## Каналы и пересылка

```toml
[[channel]]
id = "incoming"
type = "message"
capacity = 8
policy = "block"
publish = true

[[channel]]
id = "jobs"
capacity = 4
publish = true

[[pipe]]
src = "incoming"
dst = ["jobs"]
```

- Обязательны `id` и целая `capacity ≥ 0`. При `policy = "block"` (по умолчанию) запись в полную очередь ждёт, при нуле отправитель ждёт получателя. `"drop"` вытесняет самый старый элемент и требует положительной ёмкости.
- `type` принимает `message`, `image`, `tensor`, `bytes`, `signal`. Если тип опущен, он выводится по связанным каналам и портам графа, иначе используется `message`. В одной связной группе тип должен совпадать. Для `signal` нужна связь с портом графа.
- `publish = false` по умолчанию. Для доступа через `Channel.get(id)` требуется `true`. Допустимы `[[channel.metrics]]`.
- У `[[pipe]]` обязательны `src` и непустой массив `dst` существующих каналов. Источник уникален, назначения не повторяются, циклы запрещены. Чтение из источника закреплено за маршрутом.

[Проверка маршрутов и типов](../crates/server/src/config/pipe.rs) · [Каналы](ai/channel.md)

<a id="storage"></a>
## Тома и базы данных

```toml
[[volume]]
id = "state"
backend = "fs"
path = "./data"
read_only = false

[[volume]]
id = "www"
path = "./public"
read_only = true

[runtime.database]
endpoint = "ws://127.0.0.1:8000"
namespace = "spore"
database = "main"
username = "${SPORE_DB_USER}"
password = "${SPORE_DB_PASSWORD}"

[[database]]
id = "catalog"
mode = "external"
endpoint = "ws://127.0.0.1:8000"
namespace = "spore"
database = "catalog"
username = "${CATALOG_USER}"
password = "${CATALOG_PASSWORD}"

[database.retry]
enabled = true
max_attempts = 3
initial_delay = "50ms"
max_delay = "500ms"
multiplier = 2
jitter = true
```

- `[[volume]]` требует непустые `id` и `path`. Единственный поддерживаемый `backend` — `"fs"`, он же используется по умолчанию. При `read_only = false` (по умолчанию) каталог создаётся при необходимости. При `true` он должен существовать. Допустимы `[[volume.metrics]]`.
- `[runtime.database]` требует `endpoint`. Это внешнее подключение с `namespace = "spore"` и `database = "main"` по умолчанию. Секция не принимает `id`, `mode`, `path` и `metrics`. Системная БД недоступна через `Database.get()`.
- `[[database]]` требует `id` и `mode`. По умолчанию `namespace = "spore"` и `database = "spore"`. Допустимы `[[database.metrics]]`.
- `mode = "external"` требует абсолютный `endpoint` с протоколом `ws`, `wss`, `http` или `https` без учётных данных. Для обоих внешних подключений `username` и `password` задают вместе или оба опускают.
- `mode = "embedded"` принимает `path`, по умолчанию `"./data/database"`. **Ограничение текущей реализации** — [парсер](../crates/server/src/config/database.rs) принимает этот режим, но [открытие базы](../crates/agent/src/databases.rs) завершается ошибкой.
- `[database.retry]` и `[runtime.database.retry]` задают повторы чтения. В примере приведены значения по умолчанию. `max_attempts` включает первую попытку. При `enabled = false` попытка одна. Задержки положительные, `initial_delay ≤ max_delay`. `multiplier` — положительное целое, `jitter` включает случайную составляющую.

<a id="access"></a>
## Права, роли и субъекты

```toml
[access]
mode = "strict"
audit = "denied"

[[role]]
id = "reader"

[[role.channel]]
id = "jobs"
actions = ["recv"]

[[role.tool]]
id = "lookup"
actions = ["view", "call"]

[[principal]]
id = "operator"
roles = ["reader"]
attributes = { team = "ops" }

[[principal.access.agent]]
id = "assistant"
actions = ["view", "run"]
```

`access.mode` — `disabled` (по умолчанию), `permissive` (обычные операции пропускаются, явные проверки прав сохраняются) или `strict` (права обязательны). `access.audit` — `disabled`, `denied` (по умолчанию) или `all`.

У `[[role]]` и `[[principal]]` обязателен `id`. Роль содержит массивы `[[role.<вид>]]`. У `principal`, `agent` и `instance` права складываются из `roles = ["..."]` и прямых разрешений `[[principal.access.<вид>]]`, `[[agent.access.<вид>]]`, `[[instance.access.<вид>]]`. `principal.attributes` — произвольная таблица. Каждая запись требует точный `id` существующего ресурса без `*` и непустой массив `actions`.

| Вид ресурса | Все допустимые действия |
|---|---|
| `volume` | `list`, `read`, `write` |
| `model` | `view`, `run` |
| `memory` | `read`, `write`, `delete`, `manage`, `clone` |
| `agent` | `view`, `run`, `delegate`, `fork`, `manage`, `emit`, `send`, `approve`, `delete` |
| `tool` | `view`, `call` |
| `channel` | `send`, `recv`, `manage` |
| `database` | `read`, `write`, `manage` |
| `metric` | `read`, `write` для ID реестра `[[metrics]]` или `system` |
| `http-client` | `request` |

[Проверки доступа](../crates/access/src/access.rs) · [Модель прав](ai/access.md)

<a id="http"></a>
## HTTP, WebSocket и статические файлы

```toml
[[http-client]]
id = "provider"
base_url = "https://provider.example/v1/"
headers = { Accept = "application/json" }
timeout = "10s"
max_response_size = "1MiB"

[[http-server]]
id = "api"
listen = "127.0.0.1:8080"
module = "worker"
timeout = "10s"
max_request_size = "1MiB"
max_in_flight = 16

[[http-server.endpoint]]
method = "GET"
path = "/jobs/{id}"
handler = "getJob"
timeout = "3s"
max_request_size = "64KiB"
clients = [{ principal = "operator", token = "replace-me" }]

[[http-server.websocket]]
path = "/events"
handler = "events"
max_sessions = 16
max_message_size = "1MiB"
clients = [{ principal = "operator", token = "replace-me" }]

[[http-server.static]]
path = "/ui"
volume = "www"
index = "index.html"
fallback = "index.html"

[[http-server.openapi]]
enabled = true
path = "/docs"
format = ["yaml", "json"]
```

**Исходящие запросы.** У `[[http-client]]` обязателен только `id`. `base_url` — абсолютный HTTP(S) URL. По умолчанию `timeout = "10s"`, `max_response_size = "1MiB"`, оба положительные. `headers` принимает таблицу строк или массив пар `[["X-Tag", "a"], ["X-Tag", "b"]]` для повторяющихся имён. Зарезервированы `connection`, `keep-alive`, `proxy-connection`, `transfer-encoding`, `upgrade`, `te`, `trailer`, `host` и `content-length`.

**Входящие запросы.** У `[[http-server]]` обязательны `id` и `listen` в форме IP-адреса с портом. По умолчанию `timeout = "10s"`, `max_request_size = "1MiB"`, `max_in_flight = 16`. Все три положительные. `module` обязателен для JS-обработчиков. Для них требуется возможность `bytes`, для WebSocket также `websocket`.

| Вложенное объявление | Обязательные поля | Остальные параметры |
|---|---|---|
| `[[http-server.endpoint]]` | `method`, `path`, `handler` | `clients`, `timeout` и `max_request_size`. Лимиты наследуются от сервера, их можно уменьшить |
| `[[http-server.websocket]]` | `path`, `handler` | `clients`, положительные `max_sessions = 16` и `max_message_size = "1MiB"` |
| `[[http-server.static]]` | `path`, `volume` | `index = "index.html"`, необязательный `fallback`. Оба пути внутри тома |
| `[[http-server.openapi]]` | Нет, допускается одна секция | `enabled = false`, `path = "/"`, `format = ["yaml", "json"]`. Получаются пути `/openapi.yaml` и `/openapi.json` под заданным префиксом |

- Методы — `GET`, `HEAD`, `POST`, `PUT`, `PATCH`, `DELETE`, `OPTIONS`. При отсутствии отдельного `HEAD` используется `GET`. `handler` — имя экспорта модуля сервера.
- Путь начинается с `/`, без запроса и фрагмента. В endpoint и WebSocket допустимы до 25 уникальных параметров вида `{id}`, каждый занимает сегмент целиком. Сочетания метода и шаблона уникальны.
- `clients` — непустой массив пар `principal` и `token` для Bearer-аутентификации. Токен состоит из видимых ASCII-символов, уникален внутри списка. Для endpoint и WebSocket список необязателен. Для публикаций MCP и A2A обязателен. `principal` ссылается на `[[principal]]`.

[Сервер и маршруты](../crates/server/src/config/http.rs) · [Клиент](../crates/server/src/config/http/client.rs)

<a id="models"></a>
## Модели

```toml
[[model]]
id = "vision"
engine = "onnxruntime"
path = "./models/vision.onnx"
provider = "cpu"

[[model]]
id = "chat"
engine = "openai-chat"
http_client = "provider"
model = "chat-model"
stream = true
enable_thinking = false
max_context_tokens = 8192
token_counting = "auto"

[model.capabilities]
vision = false
audio = false
video = false
tools = true
parallel_tool_calls = false
structured_output = true

[model.limits]
max_concurrent_requests = 16
max_queue_size = 128

[model.retry]
max_attempts = 1
backoff = "500ms"
max_backoff = "10s"

[[model]]
id = "vectors"
engine = "openai-embeddings"
base_url = "https://provider.example/v1/"
model = "embedding-model"
```

У каждой модели обязательны `id` и `engine`. Остальные поля зависят от движка.

| `engine` | Обязательно | Допустимо дополнительно |
|---|---|---|
| `onnxruntime` | `path` | `provider = "cpu"` или `"cuda"`. По умолчанию используется CPU. Для CUDA нужна [GPU-библиотека ONNX Runtime](../examples/project/inference/README.md#запуск-на-nvidia). Только для CUDA доступен `device_id ≥ 0`, по умолчанию `0`. Допустимы `[[model.metrics]]` |
| `openai-chat` | `model` и базовый URL | `http_client`, `api_key`, `limits`, `retry`, `stream`, `enable_thinking`, `max_context_tokens`, `token_counting`, `capabilities` |
| `openai-embeddings` | `model` и базовый URL | `http_client`, `api_key`, `limits`, `retry` |

- Для внешних моделей `model` — имя у провайдера. Задать `base_url` ровно один раз, в модели или в её `http_client`. URL заканчивается на `/`, без учётных данных, запроса и фрагмента. Добавляется `chat/completions` либо `embeddings`.
- `api_key` — строка ключа для Bearer, несовместимая с заголовком `Authorization` клиента. Можно указать `api_key = "${API_KEY}"`.
- `[model.limits]` и `[model.retry]` в примере содержат значения по умолчанию. `max_concurrent_requests` и `max_attempts` положительные, `max_queue_size ≥ 0`, `0 ≤ backoff ≤ max_backoff`.
- В чате `stream = false` по умолчанию. `enable_thinking` — необязательный флаг. `max_context_tokens` — необязательное положительное число. `token_counting` допускает `auto` (по умолчанию), `estimate`, `provider`, `local`. Для локального агента допустимы только `auto` и `estimate`.
- Все шесть необязательных флагов `[model.capabilities]` показаны выше. Отсутствие флага означает, что поддержка неизвестна. `tools = false` несовместимо с `parallel_tool_calls = true`.

[Выбор движка](../crates/server/src/config/model.rs) · [Настройки внешних моделей](../crates/inference/src/llm/model.rs)

<a id="tools"></a>
## Инструменты и MCP

```toml
[[tool]]
id = "lookup"
module = "worker"
handler = "lookup"
description = "Найти запись по ключу"
input_schema = "schemas/lookup.json"
capabilities = ["console"]
context = ["call_id", "remaining_ms"]
approval = "default"
timeout = "30s"
max_concurrent = 4

[tool.annotations]
read_only = true
destructive = false
open_world = false
sensitive = false
expensive = false

[[tool]]
id = "remote_lookup"
mcp = { tool = "lookup", url = "https://tools.example/mcp" }

[[mcp]]
id = "published"
http_server = "api"
path = "/mcp"
tools = ["lookup"]
clients = [{ principal = "operator", token = "replace-me" }]
```

`[[tool]]` требует уникальный `id` из 1–64 символов `A–Z`, `a–z`, `0–9`, `_` или `-` и ровно одну цель.

| Цель | Обязательные поля и ограничения |
|---|---|
| `module = "worker"` | Имя модуля, `handler` и `input_schema`. Допустим `capabilities`, по умолчанию доступные модулю `console` и `bytes` |
| `instance = "workers"` | ID группы с `min = max = 1`, `handler` и `input_schema`. Возможности задаются в группе |
| `[tool.mcp]` через HTTP | `tool` и `url`. Необязательный `http_client` задаётся в `[[tool]]`. URL может быть относительным к `base_url` клиента в пределах того же источника. HTTPS или HTTP на loopback |
| `[tool.mcp]` через stdio | `tool` и `command`. `args` — массив строк, по умолчанию `[]`. Исключает `url` и `http_client` |

- Для локальных целей `handler` — имя экспорта, `input_schema` — путь к [файлу JSON Schema](schemas/lookup.json) относительно каталога TOML. Встроенные схемы запрещены. Схема компилируется при загрузке без сети и может использовать внутренний `$ref`. `context` — массив из `call_id`, `agent_id`, `task_id`, `context_id`, `remaining_ms`, `read_artifact`, `emit`. По умолчанию пуст. Для `sensitive = true` поле `emit` исключается.
- Для MCP имя удалённого инструмента непустое, до 512 байт. Контракт поступает от сервера. `handler`, `input_schema`, `capabilities` и непустой `context` запрещены. Заголовками `mcp-*` управляет транспорт.
- Общие параметры — необязательные `description` и `hooks`, положительные `timeout = "30s"` и `max_concurrent = 4`, `approval` со значениями `default`, `always`, `never`. По умолчанию `default`. Режим `always` требует подтверждения. У агента есть собственные правила подтверждения.
- Значения по умолчанию в `[tool.annotations]` — `read_only = false`, `destructive = true`, `open_world = true`, `sensitive = false`, `expensive = false`. Для инструмента только на чтение признак разрушительной операции не действует.
- Встроенные имена агентов зарезервированы — `request_input`, `artifact_list`, `artifact_info`, `artifact_read`, `artifact_create`, `artifact_publish`, `artifact_delete`, `memory_list`, `memory_get`, `memory_search`, `memory_save`, `memory_update`, `memory_delete`, `memory_relate`.

**Публикация через `[[mcp]]`.** Все пять полей в примере обязательны. `tools` — непустой список уникальных локальных инструментов с объектными аргументами. Повторный экспорт удалённого MCP-инструмента и перенос аргументов в HTTP-заголовки не поддерживаются. Путь фиксированный, без конфликта с маршрутами и статическими префиксами. Для вызова проверяются `view` и `call`.

[Объявления инструментов](../crates/server/src/config/tool.rs) · [Исполнение](../crates/runtime/src/tools/calls.rs) · [Подключения MCP](../crates/runtime/src/tools/mcp/client.rs)

<a id="memory"></a>
## Долговременная память

```toml
[[memory]]
id = "notes"

[memory.limits]
max_entries = 100000
max_entry_size = "64KiB"
max_storage_size = "1GiB"

[memory.extraction]
enabled = true
model = "chat"
triggers = ["task_completed"]
conflict = "append"
instruction = "Сохраняй только явно подтверждённые предпочтения."

[memory.extraction.limits]
max_tokens = 4096
timeout = "30s"
max_concurrent_tasks = 1
```

`[[memory]]` требует непустой `id` без `*` и наличие `[runtime.database]`. Обе таблицы лимитов необязательны, в примере указаны их значения по умолчанию. Все лимиты положительные. Размер записи ограничен общей квотой. Квоты ресурса действуют на все его области вместе.

Извлечение по умолчанию выключено. При `enabled = true` обязательна `model` типа `openai-chat`. Если заданы `triggers` и `conflict`, поддерживаются только показанные значения. `instruction` — необязательная дополнительная инструкция. Для доступа агента используется отдельная привязка ниже.

[Объявление памяти и привязки](../crates/agent/src/memory/config.rs) · [Хранение и поиск](ai/memory.md)

<a id="agents"></a>
## Агенты, задачи и A2A

```toml
[[agent]]
id = "assistant"
name = "Помощник"
description = "Отвечает на вопросы по каталогу"
model = "chat"
instruction = "Используй каталог для проверки данных."
tools = ["lookup"]
roles = ["reader"]
agents = [{ id = "expert" }]

[[agent.access.model]]
id = "chat"
actions = ["run"]

[[agent.access.memory]]
id = "notes"
actions = ["read", "write"]

[[agent.memory]]
id = "notes"
scope = "agent"
access = "read-write"
recall = "auto"
max_entries = 5
max_tokens = 512

[agent.context]
concurrency = "sequential"
max_tokens = 8192
reserve_tokens = 1639
strategy = "truncate"
compact_threshold = 0.8
compact_target = 0.5

[agent.limits]
max_concurrent_tasks = 8
max_queue_size = 100
queue_overflow = "reject"
max_steps = 32
max_tool_calls = 100
max_input_tokens = 49152
max_output_tokens = 16384
max_tokens = 65536
timeout = "5m"
input_timeout = "1h"
max_events = 10000
max_tool_result_size = "1MiB"
max_artifact_size = "10MiB"
max_storage_size = "256MiB"

[agent.permissions]
read_only = false
allow_destructive = true
allow_open_world = true

[agent.approval]
destructive = true
open_world = true
sensitive = false
expensive = false
timeout = "1h"
on_timeout = "reject"

[agent.input]
handler = "expert"

[agent.recovery]
volume = "state"

[agent.tasks]
max_count = 500
ttl = "30d"

[agent.artifacts]
persist = true
volume = "state"
max_versions = 3
max_count = 100
ttl = "7d"

[[agent.expose]]
http_server = "api"
path = "/assistant"
card_path = "/.well-known/agent-card.json"
public_url = "http://127.0.0.1:8080/assistant"
clients = [{ principal = "operator", token = "replace-me" }]
accept_client_contexts = false
artifact_input_modes = ["image/png"]
artifact_output_modes = ["application/json"]
artifact_inline_size = "64KiB"

[[agent.expose.skills]]
id = "catalog"
name = "Поиск"
description = "Поиск по каталогу"
tags = ["catalog"]
examples = ["Найди запись по ключу"]

[[agent]]
id = "expert"

[agent.a2a]
card_url = "https://expert.example/.well-known/agent-card.json"
```

### Объявление, права и инструменты

- У каждого агента обязателен уникальный непустой `id` без `*`. `name` и `description` необязательны. Для публикации имя по умолчанию равно ID, описание — имени.
- Локальному агенту нужны непустая `instruction` и `model` типа `openai-chat`. Проверяется разрешение `model.run`. Для работы с инструментами модель должна допускать `tools`.
- `tools` — список уникальных имён объявленных или встроенных инструментов. При подключённой памяти автоматически добавляются `memory_list`, `memory_get` и `memory_search`, кроме случая `tools = []`. Инструменты изменения памяти при наличии привязок требуют хотя бы одну привязку `read-write`.
- `roles`, `access` и [хуки](../crates/server/src/config/hooks.rs) `hooks`, `task_hooks` необязательны. В `[[agent.agents]]` каждое поле `id` указывает на объявленного агента. Записи уникальны. В примере использована равнозначная запись массивом таблиц. Если задан `[agent.input]`, обязателен `handler` с ID другого агента из этого списка.
- У `[[agent.memory]]` обязательны `id` ресурса, `scope` (`user`, `agent`, `shared`) и `access` (`read`, `read-write`). Ресурс можно подключить один раз. Для `user` нужен инициатор с идентичностью principal. Проверяются права `read` и при необходимости `write`. `recall` — `manual` (по умолчанию), `auto` или `always`. Положительные `max_entries` и `max_tokens` ограничивают выборку для контекста.
- `[agent.permissions]` фильтрует инструменты по аннотациям. `read_only` по умолчанию `false`. Значение `false` у `allow_destructive` или `allow_open_world` исключает соответствующие инструменты. По умолчанию эти ограничения отсутствуют.
- `[agent.approval]` запрашивает подтверждение по признакам `destructive`, `open_world`, `sensitive` и `expensive`. По умолчанию все четыре выключены. `timeout` положительный, по умолчанию `"1h"`. Единственное допустимое действие `on_timeout` — `reject`.

### Контекст, лимиты и хранение

| Секция | Правила |
|---|---|
| `[agent.context]` | `concurrency` — `sequential` (по умолчанию), `parallel` или `reject`. `strategy` — `truncate` (по умолчанию) или `error` |
| Размер окна | `max_tokens` берётся из `model.max_context_tokens`, иначе `8192`. Явное значение не может превышать предел модели. `reserve_tokens` по умолчанию равен 1/5 окна с округлением вверх. Оба значения положительные, резерв меньше окна |
| Сжатие истории | `0 < compact_target < compact_threshold ≤ 1`, по умолчанию `0.5` и `0.8` соответственно |
| `[agent.limits]` | Все поля и значения по умолчанию показаны выше. Счётчики неотрицательные. Параллелизм, очередь, число шагов и оба таймаута положительные. `max_events ≥ 5`, `max_tool_result_size ≥ 128B`. `queue_overflow` допускает только `reject` |
| `[agent.recovery]` | Если задана, указать ровно одно поле — `volume` с ID записываемого тома или `database` с ID именованной БД |
| `[agent.tasks]` | Необязательные `max_count` и `ttl` ограничивают хранение задач |
| `[agent.artifacts]` | `persist = false` по умолчанию. Для сохранения нужен записываемый `volume` здесь или `runtime.artifact_volume`. Необязательны `max_versions`, `max_count` и `ttl` |

Счётчики хранения положительные. `ttl` задаётся положительной длительностью с единицей `ms`, `s`, `m`, `h` или `d`. Без указания соответствующий предел хранения не задан.

### Удалённый агент и публикация

- Удалённому агенту требуется `[agent.a2a]` с `card_url`. Допустим необязательный `http_client` с правом `request` и тем же источником, если задан `base_url`. Запрещены локальные `model`, `instruction`, `tools`, привязки памяти и `expose`.
- Каждая `[[agent.expose]]` публикует локального агента. Обязательны `http_server`, `path` и непустой `clients`. `card_path` по умолчанию `/.well-known/agent-card.json`. Пути фиксированные, разные и свободные. `public_url` по умолчанию строится из `http://`, `listen` и `path`. Путь должен совпадать, порт не может быть нулевым, строка запроса запрещена. Адреса A2A требуют HTTPS, для loopback допустим HTTP.
- `accept_client_contexts = false` по умолчанию. `artifact_input_modes` и `artifact_output_modes` — списки MIME-типов, по умолчанию пустые. В карточку всегда включается `text/plain`. Необязательный `artifact_inline_size ≥ 0B` требует непустого `artifact_output_modes`.
- В `[[agent.expose.skills]]` обязательны уникальный `id`, `name`, `description` и строковый массив `tags`. `examples` — необязательный массив строк.

[Агенты](../crates/server/src/config/agent.rs) · [Лимиты](../crates/agent/src/limits.rs) · [Окно](../crates/agent/src/window.rs) · [Публикация A2A](../crates/server/src/config/http/a2a.rs)

<a id="signal"></a>
## Аудио, устройства, процессоры и сигнальные графы

```toml
[[audio-input]]
id = "mic"
device = "default"
format = "S16"
sample_rate = "48kHz"
channels = 1

[[audio-output]]
id = "speaker"
device = "default"

[[signal-device]]
id = "radio"
backend = "soapy"
[signal-device.options]
driver = "rtlsdr"

[[signal-device]]
id = "recording"
backend = "sigmf"
[signal-device.options]
path = "./data/capture.sigmf-meta"
block_frames = 4096

[[signal-processor]]
id = "nfm"
path = "./plugins/libnfm.so"
[signal-processor.params]
freq = "445949200Hz"

[[channel]]
id = "iq"
capacity = 8
type = "signal"

[[channel]]
id = "audio"
capacity = 4
publish = true

[[channel]]
id = "carrier"
capacity = 4
publish = true

[[signal-graph]]
id = "receiver"
[signal-graph.ports]
"signal-device.radio.iq_out" = "iq"
"signal-processor.nfm.iq_in" = "iq"
"signal-processor.nfm.audio_out" = "audio"
"signal-processor.nfm.carrier_out" = "carrier"
```

| Объявление | Обязательные поля | Параметры и ограничения |
|---|---|---|
| `[[audio-input]]`, `[[audio-output]]` | `id` | `device = "default"`, `format` — `F32` или `S16`, `sample_rate` и `channels` положительные. Для прямого доступа по умолчанию `F32`, 48000 Гц, один канал. В графе без явного формата допустимы оба. Захват в графе только моно |
| `[[signal-device]]` | `id`, `backend` | `options` — таблица параметров устройства. Встроенные реализации — `soapy` и `sigmf` |
| `[[signal-processor]]` | `id`, `path` к библиотеке | `params` — таблица параметров плагина, по умолчанию пустая. Имена, типы и диапазоны определяет плагин. Для целочисленного параметра `freq_hz` с единицей `Hz` используйте в TOML `freq = "433.5MHz"`. В JS и ABI имя `freq_hz` сохраняется |
| `[[signal-graph]]` | `id`, непустая таблица `ports` | Каждая строка сопоставляет полное имя порта с ID объявленного канала. Имя порта заключают в кавычки для сохранения точек |

- `soapy` передаёт пары из `options` драйверу. Значениями могут быть строки, целые, конечные вещественные числа и логические значения.
- `sigmf` требует `options.path` к `.sigmf-meta`. Поддерживаются `ci8` и `cu8`, одно описание захвата с нулевого отсчёта. `block_frames` от 1 до 4096, по умолчанию 4096. Для явной калибровки задают вместе конечный `zero_code` и положительный конечный `full_scale`.
- Порты — `signal-device.<id>.iq_out` и `iq_in`, `audio-input.<id>.pcm_out`, `audio-output.<id>.pcm_in`, `signal-processor.<id>.<порт>`. У SigMF доступен только `iq_out`.
- При подготовке графа проверяются порты плагинов, совместимость режимов и наличие источника для каждого потока. Нельзя привязать вход к `pipe.src`, создать цикл зависимостей процессоров или использовать одно радиоустройство для приёма и передачи в одном графе. На граф допускается один передатчик.

[Связывание портов](../crates/server/src/config/signal.rs) · [Проверка графа](../crates/signal/src/graph/plan.rs) · [Пример проекта](../examples/project/echo/config.toml)

<a id="metrics"></a>
## Метрики и экспорт

```toml
[system.metrics]
enabled = true
listen = "127.0.0.1:9091"
path = "/metrics"
collect_timeout = "2s"
process = false
const_labels = { site = "lab" }

[[metrics]]
id = "jobs"
prefix = "jobs"
const_labels = { service = "worker" }
export = true

[[channel]]
id = "results"
capacity = 16

[[channel.metrics]]
registry = "jobs"
collect = ["buffer", "traffic", "wait"]
```

**`[system.metrics]`** настраивает системный реестр `system` и отдельный HTTP-экспортер. По умолчанию `enabled = false`, `listen = "127.0.0.1:9091"`, `path = "/metrics"`, `collect_timeout = "2s"`, `process = false`. Путь абсолютный без запроса и фрагмента, таймаут положительный. `process = true` требует Linux. Необязательны строковый `prefix` и таблица строк `const_labels`. Имена меток с `__` в начале зарезервированы.

**`[system.metrics.push]`** настраивает отправку через `registry.push()` независимо от HTTP-экспортёра. Обязателен `url` — базовый HTTP(S) URL без учётных данных, строки запроса и фрагмента. Для авторизации указывают оба поля `username` и `password`, например `password = "${PUSH_PASSWORD}"`.

**`[[metrics]]`** требует уникальный непустой `id`, кроме `system`. Необязательны `prefix`, `const_labels` и `export = true`. При включённом экспортере запрос к `/metrics` читает `system`, а `/metrics?registry=jobs` выбирает реестр `jobs`. При `export = false` реестр недоступен через этот HTTP-маршрут.

**Привязки.** Вложенная таблица `[[<ресурс>.metrics]]` принимает `registry` (по умолчанию `system`) и `collect` (массив групп). Для одного ресурса каждый реестр указывается один раз. Явный `collect` заменяет набор по умолчанию, `[]` отключает все группы этой привязки. Если привязок нет, включённый экспортер добавляет стандартный набор в `system`. При выключенном экспортере автоматической привязки нет.

| Секция | По умолчанию | Можно добавить |
|---|---|---|
| `[[module.metrics]]` | `parse` | `timing`, `contexts` |
| `[[instance.metrics]]` | `lifecycle`, `restarts` | `duration`, `hooks` |
| `[[channel.metrics]]` | `buffer`, `traffic`, `pending` | `wait`, `residence` |
| `[[volume.metrics]]` | `io` | `timing` |
| `[[database.metrics]]` | `open`, `requests` | `statements` |
| `[[model.metrics]]` только для ONNX | `inference` | `queue` |

[Каталог метрик](../crates/runtime/src/metrics.rs) · [Экспортер](../crates/server/src/metrics.rs) · [Справочник JS API](api.md)
