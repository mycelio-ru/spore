# JS API Spore

Каждый инстанс выполняет JS-модуль в собственном контексте. Рантайм регистрирует глобальные имена из таблицы. Ими можно пользоваться без импорта. Объекты тома, файла, канала, сообщения и кадра модуль получает во время выполнения. [Регистрация биндингов](../crates/runtime/src/bindings/mod.rs)

| Глобальное имя | Точка входа | Назначение |
|---|---|---|
| `Metric` | `Metric.get(id)`, `Metric.createRegistry(options?)` | Реестры, прикладные метрики и экспорт в Prometheus. |
| `Database` | `Database.get(id)`, `Database.init()`, `Database.connect(url, options?)` | Именованная сессия или собственное подключение к SurrealDB. |
| `DatabaseValue` | `DatabaseValue.recordId(table, key)`, `DatabaseValue.recordRange(table, start, end, options?)` | Типизированные адреса записей. |
| `Volume` | `Volume.get(id)` | Класс со статическим методом выбора тома. Экземпляр предоставляет `get` и `find`. |
| `HttpClient` | `HttpClient.get(id)` | Именованный клиент HTTP(S) и WebSocket. |
| `WebSocketSession` | `client.connectWebSocket(path)`, аргумент callback в `request.upgradeWebSocket(callback)` | Обмен сообщениями по открытому соединению. |
| `Grabber` | `Grabber.builder()` | Чтение кадров из файла или RTSP. |
| `Recorder` | `Recorder.builder()` | Запись кадров в файл или публикация в RTSP. |
| `Image` | `Image.decode(bytes)`, `Image.fromTensor(tensor, {layout})` | Создание RGB8-кадра из JPEG или тензора. |
| `Tensor` | `Tensor.fromShape(shape, options)`, `Tensor.fromTypedArray(values, shape)` | Неизменяемый многомерный массив на CPU. |
| `Model` | `Model.get(id)` | Доступ к загруженной ONNX-модели по ID. |
| `Canvas` | `Canvas.builder()` | Обрезка, рамки и текст. |
| `Codec` | `Codec.marshal(value)`, `Codec.unmarshal(bytes)` | Синхронное преобразование метаданных в JSON в UTF-8 и обратно. |
| `Bytes` | `Bytes.copyFrom(view)` | Неизменяемый буфер байтов. |
| `SignalDevice` | `SignalDevice.get(id)` | Частота приёма и полудуплексная передача через SoapySDR. |
| `SignalGraph` | `SignalGraph.get(id)` | Запуск, остановка и ожидание именованного сигнального графа. |
| `SignalProcessor` | `SignalProcessor.get(id)` | Управление переменными экземпляра DSP-плагина. |
| `Channel` | `Channel.get(id)` | Типизированный обмен и закрытие канала. |
| `AudioInput`, `AudioOutput` | `AudioInput.get(id)`, `AudioOutput.get(id)` | Прямой захват или воспроизведение PCM. |
| `Message` | `Message.builder()` | Создание сообщения для отправки в канал. |
| `Instance` | `Instance.getVar(name)`, `Instance.isRunning()` | Параметры и сигнал остановки текущего инстанса. |
| `console` | `console.log(...args)` | Запись строки в журнал рантайма. |

## Metric

`Metric.get("system")` возвращает глобальный реестр, `Metric.get(id)` выбирает объявленный в `[[metrics]]` реестр. Для неизвестного ID возникает `ReferenceError`. `Metric.createRegistry({prefix?, constLabels?} = {})` создаёт отдельный реестр в памяти. Сохранённые в именованном реестре значения доступны всем инстансам процесса и переживают перезапуск группы. Вызов фабрики с тем же определением возвращает доступ к общей метрике. Несовместимое определение вызывает исключение.

```js
const registry = Metric.get("system");
const frames = registry.intCounter("frames_total", {
    help: "Published frames",
    labelNames: ["stream"],
});
frames.labels({stream: "annotated"}).inc();
const text = Metric.encode(await registry.gather(), "text");
```

### Объявление и обновление

Фабрики реестра принимают `(name, options)`. Строка `options.help` обязательна. Общие опции — `namespace`, `subsystem`, `constLabels` и упорядоченный массив `labelNames`. Значения меток — строки.

| Фабрика | Методы скалярной метрики |
|---|---|
| `counter`, `intCounter` | `inc()`, `incBy(delta)`, `get()`, `reset()`. Приращение должно быть неотрицательным. |
| `gauge`, `intGauge` | `set(value)`, `get()`, `inc()`, `dec()`, `add(delta)`, `sub(delta)`. |
| `histogram` | `observe(value)`, `getSampleCount(): bigint`, `getSampleSum(): number`. Опция `buckets` задаёт конечные строго возрастающие границы. `Metric.defaultBuckets()`, `Metric.linearBuckets(start, width, count)` и `Metric.exponentialBuckets(start, factor, count)` возвращают массив границ. |

`counter` и `gauge` по умолчанию используют `number`, опция `valueType` принимает `"f64"`, `"i64"` или `"u64"`. `intCounter` использует `u64`, `intGauge` — `i64`. Целые варианты принимают `bigint` или безопасный целый `number` в пределах выбранного типа и возвращают из `get()` значение `bigint`. Формат экспорта Prometheus может округлять большие целые значения.

С непустым `labelNames` фабрика возвращает вектор. `vector.labels({name: value})` или `vector.labels([value, …])` выбирает скалярную серию. `vector.remove(labels)` удаляет серию, `vector.reset()` очищает вектор. `metric.snapshot()` возвращает синхронную копию одного скалярного образца.

`histogram.startTimer(options?)` возвращает таймер. `stop()` записывает наблюдение в секундах, `discard()` отбрасывает его. Оба возвращают длительность и завершают таймер ровно один раз. `histogram.time(fn, options?)` учитывает и успешное завершение, и исключение, для Promise измеряет время до его разрешения или отклонения. Опция `{coarse: true}` доступна при `Metric.capabilities().coarseTimer`.

`counter.local(options?)` и `histogram.local(options?)` создают локальный буфер инстанса. `flush()` публикует накопленные значения. У локального счётчика есть `inc`, `incBy`, `get`, `reset`, у гистограммы — `observe`, `getSampleCount`, `getSampleSum`, `clear` и таймеры. Локальный вектор поддерживает `labels`, `remove`, `flush`. Опция `flushIntervalMs` проверяет срок при обновлении серии. Возврат из модуля и штатная остановка публикуют остаток, необработанное исключение отбрасывает его.

### Сбор и экспорт

| Вызов | Результат |
|---|---|
| `registry.pullingGauge(name, options, fn)` | Регистрирует скалярный gauge. Синхронный `fn()` возвращает `number` при каждом сборе. |
| `registry.collector({descriptors, collect})` | Регистрирует JS-коллектор. Дескриптор задаёт `{name, help, labelNames?, constLabels?}`. Синхронный `collect()` возвращает массив описанных семейств. Колбэки исполняются в инстансе владельца, при его остановке регистрации снимаются. |
| `registry.register(collector)`, `registry.unregister(collector)` | Добавляют или снимают имеющийся прикладной коллектор в выбранном реестре. Повторный явный `register` вызывает ошибку. Встроенные семейства доступны для чтения. |
| `collector.describe()`, `await collector.collect()`, `await registry.gather()` | Возвращают копии дескрипторов, семейств одного коллектора или всех семейств реестра соответственно. При ошибке JS-коллектора явный сбор отклоняет Promise. |
| `Metric.encode(families, format)`, `Metric.contentType(format)` | Формат `"text"` возвращает строку, `"protobuf"` — `Uint8Array` с length-delimited семействами. `contentType` возвращает соответствующий MIME-тип. |
| `registry.process({pid?, namespace?} = {})` | Регистрирует нативные метрики процесса. По умолчанию выбирает PID Spore. |
| `await registry.push({job, grouping?, mode?, collectors?, families?})` | Отправляет данные в настроенный `[system.metrics.push]`. По умолчанию `mode: "replace"` заменяет группу через PUT, `"add"` обновляет переданные семейства через POST. Источник по умолчанию — весь реестр. Для выборки укажите либо `collectors`, либо готовые `families`. Именованный реестр добавляет ключ группировки `spore_registry`. `Metric.hostnameGroupingKey()` возвращает объект с меткой `instance`. |

Семейство содержит `{name, help, type, metrics}`. Каждый образец содержит `labels` и опциональный `timestampMs`. Для `counter`, `gauge` и `untyped` значение хранится в `value`. У `histogram` есть `count`, `sum`, `buckets: [{upperBound, cumulativeCount}]`, у `summary` — `count`, `sum`, `quantiles: [{quantile, value}]`. JS-коллектор может вернуть любой из пяти типов.

`Metric.capabilities()` возвращает четыре булевых поля. `protobuf` соответствует Cargo feature `metrics-protobuf`, `push` — `metrics-push`, `process` и `coarseTimer` требуют Linux и соответствующей feature `process` или `coarse-timer`.

`[system.metrics] enabled = true` включает HTTP на `127.0.0.1:9091`. `GET /metrics` отдаёт `system`, `GET /metrics?registry=va` — только `va`. Неизвестный или закрытый для экспорта реестр даёт HTTP 404, пустой или повторный параметр `registry` — 400. При ошибке JS-коллектора HTTP отдаёт доступные семейства и число пропущенных коллекторов в `spore_scrape_collector_errors`. При выключенном HTTP остаются доступны прикладные метрики и явные привязки встроенных измерений. [Пример с двумя реестрами](../examples/project/metrics/README.md) · [Настройки и семейства метрик](ai/metrics.md)

## Database

Рантайм открывает одну сессию внешней SurrealDB на каждый ID из `[[database]]` до запуска инстансов. Повторный `Database.get(id)` из любого инстанса использует эту сессию, включая выбранную базу, авторизацию и переменные. Для независимой работы на том же соединении используйте `await db.forkSession()`. Синхронный поиск неизвестного ID выбрасывает `ReferenceError`. [Реестр](../crates/runtime/src/databases.rs) · [Конфигурация](../examples/project/database/config.toml)

```js
const db = Database.get("vehicles")
const id = DatabaseValue.recordId("vehicle", "demo")
await db.upsert(id).merge({kind: "car"})
const [rows] = await db.query("SELECT kind FROM $id", {id})
```

Контракт основан на публичных клиентских операциях Rust SDK `surrealdb = 4.1.0`. Все вызовы с вводом-выводом возвращают Promise. Таблица показывает соответствие методов SDK и точек входа Boa для внешнего режима. Для WS и HTTP доступны также схемы WSS и HTTPS с TLS. Live-подпискам нужен WebSocket, переносу дампа нужен HTTP. [Версия и Cargo features](../crates/database/Cargo.toml) · [Методы Rust SDK](https://docs.rs/surrealdb/4.1.0/surrealdb/struct.Surreal.html)

| Операции SDK | Вызовы JS | Результат |
|---|---|---|
| `init/new/connect/with_capacity` | `Database.init()`, `await db.connect(url, options?)`, `await Database.connect(url, options?)` | Собственный клиент. Опции подключения включают `namespace`, `database`, `username`, `password`, `capacity` и `websocket` с полями `readBufferSize`, `writeBufferSize`, `maxWriteBufferSize`, `maxMessageSize`. Пара логин/пароль задаёт вход пользователем уровня базы. Учётные данные также можно передать позднее через `signin`. |
| `clone/shutdown/wait_for/health/version` | `forkSession()`, `close()`, `waitFor("connection" \| "database")`, `health()`, `version()` | Дочерняя сессия наследует параметры и авторизацию. Владелец собственного клиента закрывает соединение. Закрытие именованной или дочерней JS-ссылки освобождает её. `version()` возвращает строку. |
| `use_ns/use_db/use_defaults/set/unset` | `use({namespace?, database?})`, `useDefaults()`, `set(name, value)`, `unset(name)` | Методы выбора возвращают объект с полями `namespace` и `database`. Методы переменных возвращают `undefined`. |
| `signup/signin/authenticate/refresh/invalidate` | `signup(credentials)`, `signin(credentials)`, `authenticate(token)`, `refresh(token)`, `invalidate(token?)` | Для root передаются `{user, pass}`, для пользователя namespace добавляется `ns`, для пользователя базы — также `db`. Для record access передаются `{ns, db, ac, ...params}`. Токен — строка или `{access, refresh}`. Передача токена в `invalidate` отзывает refresh-токен. |
| `query/query.bind/take/check` | `query(sql, params?)`, `queryTyped(sql, params?)` | Массив результатов по операторам. Пакет задаётся одной строкой. Обычный SELECT возвращает массив в соответствующем элементе. Ошибка оператора отклоняет весь Promise и содержит индекс с нуля. |
| `with_stats/take_errors/num_statements` | `queryStats(sql, params?)` | Массив объектов `{executionTimeMs, value}` или `{executionTimeMs, error}`. Позиция и длина сохраняются при ошибке отдельного оператора. |
| `stream_items` | `queryStream(sql, params?)` | Асинхронный итератор. Событие строки содержит `{type: "row", statement, value}`, завершение — `{type: "end", statement, executionTimeMs, error}`. |
| `select/delete/range` | `select(target)`, `delete(target)` | Для одного ID возвращается запись или `undefined`. Таблица и диапазон возвращают массив. Строковый target обозначает имя таблицы. Для ID и диапазона используются фабрики `DatabaseValue`. |
| `select_raw` | `const raw = await db.selectRaw(target)` | Синхронные `raw.get()`, `raw.opt()`, `raw.vec()`, `raw.arrayLength()` читают полученный нативный ответ. Данные удерживает объект `raw`. |
| `create/insert/update/upsert` | `create(target)`, `insert(target)`, `update(target)`, `upsert(target)` | Синхронные построители сохраняют сессию и цель. Вызов `execute()` отправляет операцию без модификатора. Метод `content(data)` задаёт полное содержимое. Для вставки поддержан массив записей. |
| `merge/patch/insert.relation` | `update(target).merge(obj)`, `upsert(target).patch(ops)`, `insert(table).relation(edges)` | И update, и upsert поддерживают merge и массив операций patch с `op` из `add/remove/replace/change`. У ребра поля `in` и `out` содержат record ID. Также доступен `relate(from, edge, to, data?)`. |
| `run/args` | `run(functionName, args?)` | Результат функции. Позиционные аргументы передаются массивом. |
| `begin/read_only/strict/max_staleness/isolation` | `beginTransaction({readOnly?, strict?, maxStalenessMs?, isolation?} = {})` | Нативная `DatabaseTransaction`. Уровни изоляции — `"snapshot"` и `"serializable"`. На объекте доступны запросы, статистика, поток строк, CRUD и `api()`. |
| `Transaction::client/snapshot/commit/cancel` | `tx.client()`, `await tx.snapshot()`, `await tx.commit()`, `await tx.cancel()` | `client()` даёт сессию для операций вне транзакции. Commit и cancel возвращают эту сессию. Последующая операция на завершённой транзакции отклоняется. Рантайм освобождает открытые транзакции при выходе инстанса. |
| `select.live/IndexedResults::stream` | `live(target)`, `liveQuery(sql, params?, statementIndex?)` | Курсор уведомлений `{queryId, action, data}`. В `liveQuery` можно выбрать оператор по индексу или получать события всех LIVE-операторов. `for await`, `next()`, `return()`, `close()` и `kill()` управляют курсором. При потере соединения ожидание выдаёт ошибку SDK. Для дальнейших событий модуль открывает новую подписку. |
| `api/prefix/header/invoke` | `db.api(prefix?, defaultHeaders?)`, `api.invoke(method, path, options?)`, `api.get/post/put/patch/delete/trace(path, options?)` | Вызов маршрута из `DEFINE API`. Опции `headers` и `query` принимают строки, `body` — значение БД. Возвращается `{status, headers, body}`. При `valueOnly: true` возвращается тело успешного ответа, прочие статусы отклоняют Promise. |
| `export/import` | `export(file, options?)`, `exportStream(options?)`, `import(file)` | Аргумент `file` получается через `Volume.get(id).get(path)`. Экспорт атомарно публикует завершённый файл в записываемом томе. Потоковый экспорт отдаёт блоки `Bytes` через курсор. |

Параметр `tables` экспорта принимает boolean или массив имён. Флаги `databaseDefinition`, `users`, `accesses`, `params`, `functions`, `analyzers`, `records`, `apis`, `buckets`, `modules`, `configs`, `sequences` задают состав дампа. SDK 4.1.0 сохраняет текущее состояние записей. При `versions: true` экспорт отклоняется. [Опции SDK](https://docs.rs/surrealdb/4.1.0/surrealdb/method/struct.Export.html)

### Значения и владение данными

- `DatabaseValue.recordId(table, key)` сохраняет тип ключа, включая составной. `recordRange(table, start, end, {startInclusive = true, endInclusive = false} = {})` задаёт границы. `undefined` открывает соответствующий конец диапазона.
- `query` отображает `NONE` в `undefined`, `NULL` в `null`, record ID и дату — в строки. `db.typed()` синхронно создаёт представление той же сессии с точными результатами для CRUD, запросов и функций. `queryTyped` включает этот режим для одного запроса. Большие знаковые целые возвращаются как BigInt. Значения со специальным типом SDK, в том числе UUID, decimal, duration и record ID, можно передавать обратно как `DatabaseValue`. Его `toString()` даёт запись в SurrealQL.
- Поля объектов, элементы массивов, переменные и аргументы функций проходят через общий конвертер. Изменяемый `Uint8Array` фиксируется при вызове с учётом смещения. Неизменяемые `Bytes` сохраняют исходный Rust-буфер до сериализации. Числовые массивы из `Float32Array`, `Float64Array`, float32-тензоров формы `[D]` или `[1,D]` собираются в Rust. Упакованный вектор задаётся как `db.vector(bytes, {dtype:"float32", byteOrder:"little"})`.
- Ошибка связи или тайм-аут после отправки записи оставляет её результат неизвестным. Повторная отправка — решение вызывающего модуля. [Обработка запросов](../crates/database/src/lib.rs) · [Контрактный тест из Boa](../crates/spore/tests/fixtures/database/client.js)

## Volume и File

Тома объявляются в конфигурации через `[[volume]]`. Доступен файловый бэкенд POSIX. Путь файла отсчитывается от корня тома и использует разделитель `/`. [Контракт Volume](ai/volume.md) · [Контракт File](ai/file.md)

| Вызов или свойство | Результат | Поведение |
|---|---|---|
| `Volume.get(id)` | `Volume` | Синхронно возвращает экземпляр для настроенного ID. Неизвестный ID вызывает `ReferenceError`. |
| `volume.get(path)` | `File` | Синхронно проверяет форму пути и возвращает ссылку. Файл может быть создан позже. |
| `volume.find({ filter } = {})` | `File[]` | Синхронно перечисляет файлы, включая вложенные. Без фильтра возвращает все файлы. Предикат `filter(file)` должен вернуть boolean. Ошибка обхода или фильтра выбрасывается при вызове. |
| `file.path` | `string` | Относительный путь, доступный только для чтения. |
| `file.read({ offset, size } = {})` | `Promise<Uint8Array>` | Читает до `size` байтов со смещения `offset`. По умолчанию читает с начала до конца. Оба параметра — неотрицательные безопасные целые числа. В конце файла и за ним результат пуст. |
| `file.readText()` | `Promise<string>` | Читает файл целиком как UTF-8. Некорректная кодировка отклоняет Promise. |
| `file.write(bytes)` | `Promise<void>` | Фиксирует переданный диапазон `Uint8Array` при вызове. Создаёт родительские каталоги и атомарно публикует файл. Том с `read_only = true` отклоняет запись. |

```js
const source = Volume.get("source");
const images = source.find({ filter: file => file.path.endsWith(".jpg") });
for (const file of images) {
    const header = await file.read({ size: 16 });
    console.log(file.path, header.length);
}
```

## HTTP и WebSocket

### Входящий HTTP-запрос

В `[[http-server]]` поле `module` выбирает JS-модуль, а в `[[http-server.endpoint]]` поле `handler` задаёт имя экспортированной функции. Spore вызывает её в отдельном инстансе для каждого запроса и ожидает объект ответа или Promise с этим объектом. Ниже `echo` обслуживает `POST /echo/{label}`, а `downloadReport` — `GET /reports/latest`. [Полная конфигурация проекта](ai/http.md#1-конфигурация)

| Поле или метод | Что получает обработчик |
|---|---|
| `request.method`, `request.path`, `request.params` | HTTP-метод, путь без строки запроса и объект с декодированными значениями именованных сегментов пути. |
| `request.rawQuery`, `request.query` | Исходная строка после `?` и декодированные пары параметров, включая повторы. |
| `request.headers` | Заголовки с поиском по имени без учёта регистра. |
| `request.body`, `request.text()`, `request.json()` | Неизменяемые `Bytes` и два способа синхронно прочитать их как UTF-8 или JSON. Неперехваченная ошибка декодирования входного тела даёт HTTP 400. |

У `request.query`, `request.headers` и заголовков ответа клиента есть `get(name)` для первого значения и `getAll(name)` для всех. Для отсутствующего имени они возвращают `undefined` и `[]` соответственно. Перебор `for (const [name, value] of fields)` сохраняет повторные значения. Имена query-параметров чувствительны к регистру.

```js
// operator.js
export function echo(request) {
    return { json: { label: request.params.label, value: request.json() } };
}

export function downloadReport() {
    return {
        headers: {
            "Content-Type": "application/pdf",
            "Content-Disposition": 'attachment; filename="latest.pdf"',
        },
        body: Volume.get("reports").get("latest.pdf"),
    };
}
```

Ответ принимает `status` от 200 до 599 (по умолчанию 200) и `headers` как объект строк или массив пар для повторяющихся имён. Поле `json` кодирует значение, включая `null`. Поле `body` принимает строку, `Bytes`, `Uint8Array` или `File` из тома. Выбирайте одно из этих полей или опустите оба для пустого ответа. Файл передаётся частями. Длину и заголовки соединения формирует транспорт.

### Исходящий HTTP-запрос

`HttpClient.get(id)` синхронно выбирает клиент из `[[http-client]]`. Неизвестный ID вызывает `ReferenceError`. Клиент доступен в фоновом инстансе и в обработчике запроса. Для клиента с `base_url` можно задать относительный путь или полный URL с теми же схемой, хостом и портом. Клиенту без базы передаётся полный URL. [Параметры клиента](ai/http.md#4-именованные-клиенты)

```js
// client.js
export async function sendReady() {
    const client = HttpClient.get("operator-api");
    const response = await client.request("echo/test", {
        method: "POST",
        json: { ready: true },
    });
    if (!response.ok) throw Error("HTTP " + response.status + " " + response.text());
    return response.json();
}
```

`client.request(url, options = {})` по умолчанию выполняет GET. Опции `method`, `headers`, `query`, `json` и `body` относятся к одному вызову. Заголовки вызова заменяют одноимённые значения из конфига. Для `query` подходят объект строк и массив пар, например `[["tag", "a"], ["tag", "b"]]`. Они добавляются к параметрам URL. Форматы `json` и `body` такие же, как у ответа обработчика.

Promise возвращает `status`, `ok`, `headers`, `body: Bytes` и синхронные методы `text()`, `json()`. Свойство `ok` истинно для 2xx. При 3xx клиент возвращает ответ с `Location`, при 4xx и 5xx статус и тело также доступны модулю. Сетевой сбой, ошибка TLS, превышение `timeout_ms` или `max_response_bytes` отклоняют Promise.

### WebSocket-сессия

Функция из `[[http-server.websocket]].handler` может вернуть обычный HTTP-ответ до переключения протокола. Чтобы принять соединение, верните `request.upgradeWebSocket(callback)`. Callback получает `WebSocketSession`. После его завершения Spore закрывает сессию. Именованный клиент открывает такую же сессию через `await client.connectWebSocket(path)`. Относительный путь на базе HTTP соответствует WS, на базе HTTPS — WSS с проверкой сертификата. [Настройка маршрута и лимитов](ai/http.md#41-websocket-на-сервере-и-клиенте)

| Вызов | Результат | Поведение |
|---|---|---|
| `socket.send(message)` | `Promise<void>` | Передаёт строку, `Bytes` или `Uint8Array`. Дождитесь записи перед изменением переданного массива. |
| `socket.recv()` | `Promise<string \| Bytes \| null>` | Возвращает следующее целое сообщение или `null` после штатного закрытия. При обрыве связи ожидающие чтение и запись отклоняются. |
| `socket.close()` | `Promise<void>` | Начинает штатное закрытие и ожидает его завершения. |

```js
// events.js
export function events(request) {
    return request.upgradeWebSocket(async socket => {
        const message = await socket.recv();
        if (message !== null) await socket.send(message);
    });
}
```

```js
const socket = await HttpClient.get("operator-api").connectWebSocket("/ws/events");
try {
    await socket.send("ping");
    console.log(await socket.recv());
} finally {
    await socket.close();
}
```

HTTP-таймаут ограничивает рукопожатие. Для открытых входящих соединений действуют отдельная квота `max_sessions` и лимит одного сообщения `max_message_bytes`. Для исходящей сессии размер сообщения в обоих направлениях ограничен настройкой клиента `max_response_bytes`.

## Grabber и Recorder

Оба класса предоставляют `builder().setUrl(url).build()`. Допускаются путь к локальному файлу и RTSP-адрес. Для RTSP можно вызвать `setUsername(string)` и `setPassword(string)` до `build()`. Recorder дополнительно принимает `setFrameRate(fps)`, целое число от 1 до 1000, по умолчанию 25. Настройка выполняется синхронно, ввод-вывод начинается при первом `grab()` или `record(image)`.

- `await grabber.grab()` возвращает `Image`, при конце файла — `undefined`. При временном обрыве RTSP тот же Promise ожидает кадр после переподключения. Ожидание кадра за одну попытку ограничено 8 с, общий бюджет одного вызова — 25 с. Паузы между попытками растут с 250 мс до 2 с. Отказ в доступе, ошибка формата или исчерпание бюджета отклоняют Promise. После окончательной ошибки для новой серии попыток создайте новый Grabber.
- `await recorder.record(image)` передаёт пиксели на вход FFmpeg. Все кадры одной записи должны иметь размеры первого кадра. Ошибки кодирования и публикации могут проявиться при следующей записи или закрытии. При потере RTSP-приёмника Recorder завершает запись ошибкой. Решение о запуске новой публикации принимает модуль.
- Для RTSP время кадра отсчитывается по монотонным часам хоста с момента получения полного декодированного кадра в Grabber. Метка сохраняется при передаче через Channel, обрезке и рисовании на Canvas. Для изображений без метки, повторов и кадров, поступивших вне порядка, Recorder использует время записи и поддерживает возрастающие PTS. `setFrameRate` задаёт номинальную частоту RTSP и интервал ключевых кадров в кадрах. Для локального файла эта же настройка определяет фиксированный шаг времени каждого кадра.
- `await grabber.close()` прерывает ожидающее чтение. `await recorder.close()` завершает принятую запись и выпускает отложенные кадры. Для файлов результатом служит новый файл H.264/Matroska. При закрытии до первого кадра файл не создаётся. Если целевой файл уже существует, запись завершается ошибкой и сохраняет его содержимое. Повторный вызов закрытия возвращает прежний результат.

У одной сессии может выполняться одна операция с кадром. Второй одновременный вызов и вызов после начала закрытия отклоняют Promise. Инстансы работают независимо. [Пример с MediaMTX](../examples/project/media/README.md)

## Image и Canvas

`Image.decode(uint8Array)` синхронно создаёт кадр из JPEG. Свойства `width`, `height` и `format` доступны для чтения. Метод `image.encode("jpeg")` возвращает `Uint8Array`, пригодный для записи через `file.write()`. Он доступен и у кадра, полученного через канал.

Вызов `image.toTensor()` возвращает `float32` формы `[1, 3, H, W]` со значениями RGB в диапазоне 0…255. Опция `layout: "NHWC"` задаёт форму `[1, H, W, 3]`. Параметры `width` и `height` по умолчанию равны размерам кадра. При их изменении используется ближайший сосед. `normalize: true` делит значения на 255 и доступен только для `float32`.

```js
const input = image.toTensor({width: 640, height: 640, normalize: true});
const view = image.toTensor({dtype: "uint8", layout: "NCHW"});
const frame = Image.fromTensor(view, {layout: "NCHW"});
```

При исходном размере `uint8` разделяет пиксели кадра для обоих порядков осей. Смена размера или типа создаёт плотный тензор в выбранном порядке.

Для моделей с фиксированным размером входа `image.toLetterboxTensor(width, height)` возвращает `{tensor, scale, left, top}`. Оба размера — положительные целые числа. Метод масштабирует RGB-кадр с сохранением пропорций и билинейной интерполяцией, центрирует его на фоне RGB(114, 114, 114) и делит значения на 255. Результат записывается сразу в плотный `float32[1, 3, height, width]`. Для обратного перевода координаты вычтите `left` из X или `top` из Y и разделите на `scale`. [Применение в YOLO](../examples/project/va/src/lib/ai/yolo.js)

Метод `Image.fromTensor(tensor, {layout})` требует тензор `uint8` с одним изображением в батче и тремя RGB-каналами. Плотный диапазон HWC, включая срез целых строк со смещением, переходит в кадр с общим владением. Планарные данные и срезы с промежутками между строками упаковываются в один RGB8-буфер. [План преобразований](ai/tensor.md)

```js
const canvas = Canvas.builder().setImage(image).build();
const cropped = canvas.addModifier(new Canvas.CropModifier(x, y, width, height)).commit();
```

Координаты — целые числа от нуля, размеры — положительные целые числа в пикселях. Каждая обрезка задаётся относительно результата предыдущей. Выход за его границы вызывает `RangeError`. Метод `commit()` возвращает неизменяемый `Image`. [Пример cropper](../examples/project/cropper/README.md)

Методы `canvas.getWidth()` и `canvas.getHeight()` возвращают текущие размеры с учётом обрезки. Метод `canvas.addRectangle(x, y, width, height)` рисует белую рамку толщиной в один пиксель. Метод `canvas.addText(x, y, text)` рисует строку белым шрифтом DejaVu Sans Mono с масштабом 16 пикселей. Начало строки задаётся от левого верхнего угла. Выступающие за край части букв обрезаются.

Оба метода принимают неотрицательные координаты в пикселях и округляют дробные значения вниз. Рамка должна целиком помещаться в кадр и занимать хотя бы один пиксель по каждой оси. Начало строки также должно находиться внутри кадра. Оба метода возвращают тот же Canvas. Операции применяются в порядке вызовов. Ранее полученные результаты `commit()` сохраняют свои пиксели.

## Tensor

`Tensor.fromShape(shape, {dtype = "float32"} = {})` создаёт нулевой тензор типа `float32` или `uint8`. Форма `[]` задаёт скаляр, ось длины 0 даёт пустой результат. `Tensor.fromTypedArray(values, shape)` копирует видимый диапазон `Float32Array` или `Uint8Array`. Число элементов должно совпасть с произведением размеров. Свойства `dtype` и `shape` доступны для чтения; каждый запрос `shape` возвращает отдельный массив.

```js
const t = Tensor.fromTypedArray(new Uint8Array([0, 1, 2, 3, 4, 5]), [2, 3]);
const columns = t.slice([[0, 2], [1, 3]]);
const flat = columns.transpose([1, 0]).reshape([4]);
const values = flat.toTypedArray(); // Uint8Array [1, 4, 2, 5]
```

Метод `slice` принимает пару границ для каждой оси, правая граница исключается. Для `transpose(axes)` элемент `axes[i]` задаёт исходную ось, которая займёт позицию `i`. Оба метода разделяют хранилище с исходным тензором. `reshape` сохраняет логический порядок и при необходимости материализует элементы. `toTypedArray()` всегда возвращает независимую копию в порядке строк. Неверный тип аргумента вызывает `TypeError`, недопустимые размеры, диапазоны или перестановка осей — `RangeError`. [Реализация](../crates/runtime/src/bindings/tensor.rs)

## Model

### Конфигурация и выбор устройства

```toml
[[model]]
id = "double_cpu"
engine = "onnxruntime"
path = "./model/double.onnx"
provider = "cpu"
```

`id`, `engine` и `path` обязательны. ID уникален в пределах конфигурации, относительный путь отсчитывается от каталога TOML. По умолчанию используется `provider = "cpu"`. Для `provider = "cuda"` соберите Spore с флагом `--features cuda` и укажите путь к GPU-библиотеке ONNX Runtime через `ORT_DYLIB_PATH`. Необязательный `device_id` задаёт индекс среди видимых процессу GPU, по умолчанию 0. Указание `device_id` для CPU вызывает ошибку разбора. [Сборка и запуск на NVIDIA](../examples/project/inference/README.md#запуск-на-nvidia)

На Linux x86_64 распакуйте архив `onnxruntime-linux-x64-1.23.2.tgz` из релиза ONNX Runtime. Перед запуском Spore задайте `ORT_DYLIB_PATH` с абсолютным путём к `lib/libonnxruntime.so.1.23.2` в распакованном каталоге. Эта пара проверена с крейтом `ort` версии `2.0.0-rc.15` и C API 23. [Релиз ONNX Runtime](https://github.com/microsoft/onnxruntime/releases/tag/v1.23.2) · [Команды установки и запуска](../examples/project/inference/README.md)

Spore открывает все модели до запуска первого инстанса, включая конфигурации с `min = 0`. У каждого ID своя сессия. При недоступной библиотеке, отсутствующем или повреждённом файле либо неподдерживаемой сигнатуре `spore serve` возвращает ненулевой код и сообщает ID, путь модели и причину. Поддерживаются графы с одним входом и одним или несколькими именованными выходами. Каждый порт должен быть тензором `float32` или `uint8`.

Для CUDA ошибка регистрации провайдера или открытия сессии на выбранном устройстве завершает старт. Диагностика включает `device_id`. В успешно открытой сессии ONNX Runtime распределяет узлы графа по доступным ядрам, включая CPU для отдельных операций. [Провайдеры ONNX Runtime](https://onnxruntime.ai/docs/execution-providers/)

### Вызов из модуля

`Model.get(id)` синхронно возвращает модель из секции `[[model]]`. Неизвестный ID вызывает `ReferenceError`, аргумент другого типа — `TypeError`. Инстансы, запросившие один ID, используют общую сессию.

```js
const model = Model.get("double_cpu");
const input = Tensor.fromTypedArray(new Float32Array([1, 2, 3]), [1, 3]);
const { doubled } = await model.run(input);
console.log(doubled.toTypedArray().join(", ")); // 2, 4, 6
```

`run(tensor)` возвращает Promise. При успехе он даёт объект с пустым прототипом, где каждому имени выхода ONNX соответствует собственное свойство с экземпляром `Tensor`. Тип входа, отличный от `Tensor`, отклоняет Promise с `TypeError`. Несовпадение dtype, ранга или фиксированного размера оси и ошибка оператора ONNX отклоняют Promise с `Error`. Для динамических осей используются размеры переданного тензора. Вызовы одной сессии выполняются по очереди на рабочих потоках.

На CPU плотный вход, включая непрерывный срез со смещением, заимствуется на время вычисления. Несмежный вход упаковывается один раз в логическом порядке. Каждый выход копируется из памяти ONNX Runtime во владеющий буфер Spore и остаётся доступным после следующего запуска модели. Вызов `toTypedArray()` создаёт дополнительную копию для JS. [Пример с плотным входом и срезом](../examples/project/inference/src/check.js)

Для CUDA тензоры Spore также размещаются в оперативной памяти. ONNX Runtime переносит данные на устройство по мере надобности и возвращает выходы на CPU. Promise завершается, когда все именованные выходы скопированы в тензоры Spore и готовы к чтению. [Передача данных между CPU и устройством](https://onnxruntime.ai/docs/performance/tune-performance/iobinding.html)

## Bytes

`Bytes.copyFrom(view)` синхронно создаёт неизменяемый буфер из диапазона переданного `Uint8Array`. Свойство `byteLength` доступно только для чтения. Каждый вызов `toUint8Array()` создаёт отдельную изменяемую копию.

```js
const input = new Uint8Array([10, 20, 30]);
const bytes = Bytes.copyFrom(input.subarray(1)); // byteLength === 2
input.fill(0);
const copy = bytes.toUint8Array(); // [20, 30]
```

## Codec

`Codec.marshal(value)` возвращает `Bytes` с JSON в UTF-8. Поддерживаются `null`, boolean, строки Unicode, конечные числа (включая `-0`), плотные массивы и обычные объекты со строковыми ключами. Объект может иметь стандартный или нулевой прототип. Кодек читает собственные перечисляемые свойства данных; аксессоры, неперечисляемые свойства, дополнительные свойства массива и ключи-символы вызывают `TypeError`. Циклы, повторные ссылки на объект, непарные суррогаты UTF-16 и вложенные ресурсы, включая `Image`, также вызывают `TypeError`. Допускается вложенность до 127 контейнеров.

`Codec.unmarshal(bytes)` принимает `Bytes` и каждый раз создаёт независимое JS-значение. Объекты получают стандартный прототип. Неверный тип аргумента вызывает `TypeError`, повреждённый UTF-8 или некорректный JSON — `SyntaxError`. При ошибке исходные байты остаются доступными.

```js
const bytes = Codec.marshal({ label: "car", confidence: 0.92 });
const detection = Codec.unmarshal(bytes);
```

## SignalGraph и SignalProcessor

`SignalDevice.get(id)`, `SignalGraph.get(id)` и `SignalProcessor.get(id)` синхронно возвращают дескрипторы из секций `[[signal-device]]`, `[[signal-graph]]` и `[[signal-processor]]` соответственно. Неизвестный ID вызывает `ReferenceError`. Связи портов и каналы задаются в TOML. [Пример конфигурации](../crates/spore/tests/fixtures/signal-graph/config.toml)

| Вызов | Результат | Когда завершается |
|---|---|---|
| `device.setCenterFrequency(hz)` | `Promise<void>` | Сохраняет частоту для следующего запуска RX через SoapySDR. Принимает конечное неотрицательное `number` в Гц. Для записи SigMF и занятого устройства вызов отклоняется. |
| `device.ptt(graphId, hz)` | `Promise<void>` | После запуска графа с `signal-device.<id>.iq_in`. Частота TX задаётся явно положительным конечным `number` в Гц. Драйвер активирует TX при поступлении первого блока. |
| `device.ptt(null)` | `Promise<void>` | После остановки TX и возврата ранее работавшего RX. Без активной передачи завершается сразу. При ошибке отключения или перезапуска приёма отклоняется. |
| `graph.start()` | `Promise<void>` | После согласования режимов и запуска всех привязанных ресурсов. Повторный вызов для работающего графа использует текущий запуск. Для графа с передатчиком всегда отклоняется. |
| `graph.stop()` | `Promise<void>` | После отключения веток этого графа и остановки его последних потребителей. Остановка неактивного графа завершается сразу. |
| `graph.wait()` | `Promise<"eof" \| "stopped">` | При естественном завершении или явной остановке. При отказе отклоняется с диагностикой. До первого успешного запуска отклоняется. |
| `processor.get(name)` | `Promise<boolean \| bigint \| number \| string>` | После чтения переменной согласно паспорту экземпляра. |
| `processor.set(name, value)` | `Promise<void>` | После применения значения плагином. Записи одного экземпляра выполняются последовательно. Ошибки типа, диапазона и доступа отклоняют Promise. |

Перед первым запуском RX через SoapySDR задайте центр через `await device.setCenterFrequency(433_500_000)`. Устройство открывается при `graph.start()`. Фактический центр доступен в `block.centerHz` на выходе I/Q. Для смены центра остановите все графы этого устройства, задайте новое значение, запустите графы и заново получите дескрипторы потоковых каналов через `Channel.get(id)`. Настройку NFM внутри полосы можно менять во время приёма через `await processor.set("freq_hz", 433_512_500n)`. [Пример HackRF](../examples/project/hackrf/receiver.js)

`await radio.ptt("transmitter", txHz)` останавливает один активный граф приёма на том же устройстве. При нескольких графах RX или уже занятом TX вызов отклоняется. `await radio.ptt(null)`, остановка передающего графа, выход вызвавшего инстанса, EOF и сбой освобождают передатчик. Приём возобновляется с прежней частотой в новом поколении, для которого нужно повторить `Channel.get(id)`. Вызов `stop()` у приостановленного графа RX отменяет его возврат. Прежний `wait()` приёмника завершается со значением `"stopped"`. [Конфигурация и обработчик PTT](ai/sdr.md#передача-через-signaldevice-и-ptt)

Звуковые устройства задаются в TOML. Выход `audio-input.<id>.pcm_out` и вход `audio-output.<id>.pcm_in` запускаются и останавливаются вместе с графом. Вход ALSA поддерживает моно `F32` и `S16`. В [примере измерителя](../examples/project/meter/config.toml) JS читает только вычисленный уровень через `Channel.get("levels")`. [Описание режимов и запуска](ai/sdr.md#audioinput-и-измерение-уровня-pcm)

Вызов `wait()` относится к последнему успешному запуску на момент вызова. Даже если сразу запустить граф снова, уже полученный Promise вернёт исход своего запуска. Если отказала отдельная ветка, остальные могут продолжать работу. В графе TX ошибка любой ветки останавливает весь граф. Значение `"eof"` для TX подтверждает приём данных драйвером, без гарантии передачи последнего сэмпла в эфир. Когда граф завершится, `wait()` отклонится с одной ошибкой, в которой перечислены отказавшие ресурсы и причины отказов за этот запуск. При EOF обработчики завершают работу после последнего блока. Непрочитанный блок в закрытой очереди наблюдения можно забрать, пока процесс работает. [JS-пример с конечным источником](../crates/spore/tests/fixtures/signal-graph/receiver.js)

Переменные доступны и в простое. Имя, начальное значение, права и единицы задаёт плагин. После остановки Spore создаёт новый экземпляр с исходными параметрами при следующем обращении. Для записи `i64` подходит `bigint` в диапазоне типа или безопасное целое `number`, для `f64` — конечное `number`. Прочитанный `i64` всегда имеет тип `bigint`. Стартовые параметры из TOML и опубликованные переменные могут иметь одинаковые имена и разную семантику. [Биндинг SignalProcessor](../crates/runtime/src/bindings/signal.rs)

## AudioInput и AudioOutput

Устройства объявляют в `[[audio-input]]` и `[[audio-output]]`. Прямой доступ работает и без `[[signal-graph]]`. Вызов `get(id)` синхронно возвращает дескриптор, неизвестный ID вызывает `ReferenceError`. Все дескрипторы одного направления и ID внутри инстанса управляют одним сеансом. Режим задают `format`, `sample_rate_hz` и `channels`. Для прямого доступа по умолчанию используются `F32`, 48 000 Гц и один канал. JS читает `format`, `sampleRateHz` и `channels`. Вход поддерживает только моно.

| Операция | Результат |
|---|---|
| `await device.open()` | Открывает ALSA в заданном режиме. Повторный вызов до закрытия или занятое устройство отклоняет Promise. |
| `await input.read()` | Возвращает `{data, frames, discontinuity}`. `data` содержит `Bytes`, `frames` — число кадров типа `number`. После восстановления от переполнения первый пакет отмечен `discontinuity: true`. |
| `await output.write(data)` | Принимает непустой `Bytes` с целыми кадрами и завершается после записи всех кадров в ALSA. |
| `await device.close()` | Прерывает ожидание передачи, доигрывает уже принятый выход и освобождает устройство. Закрытие можно повторить. |

Сэмплы `F32` или `S16` идут в порядке байтов хоста с чередованием каналов. Автоконвертации нет. Один сеанс выполняет одну операцию ввода или вывода одновременно. В пределах рантайма графы и инстансы разделяют блокировку по точному значению `device`, включая разные ID и направления. Разные имена ALSA, указывающие на одно физическое устройство, считаются разными ключами. Выход инстанса, ошибка и остановка прерывают оставшийся вывод и освобождают устройство. Для полного проигрывания дождитесь `close()`. [Биндинг и завершение сеанса](../crates/runtime/src/bindings/audio.rs)

```js
// mic и speaker настроены на одинаковый режим PCM
const mic = AudioInput.get("mic");
const speaker = AudioOutput.get("speaker");
await mic.open();
let packet;
try {
    packet = await mic.read();
} finally {
    await mic.close();
}
await speaker.open();
try {
    await speaker.write(packet.data);
} finally {
    await speaker.close();
}
```

## Channel и Message

Канал объявляется через `[[channel]]`. Чтобы открыть его из JS-модуля или HTTP-обработчика, укажите `publish = true`. По умолчанию канал доступен только нативным потребителям. При обновлении существующего конфига добавьте `publish = true` в каждую секцию канала, который JS открывает через `Channel.get(id)`. [Биндинг Channel](../crates/runtime/src/bindings/channel.rs) · [Биндинг Message](../crates/runtime/src/bindings/message.rs)

Ключ `type` необязателен. Порт графа задаёт `signal`. Явное ограничение распространяется по всем связанным `pipe` в обе стороны. Если ограничений нет, выбирается `message`. Несовместимые типы или `signal` без графа вызывают ошибку при загрузке TOML.

| `channel.type` | Значение для записи и чтения |
|---|---|
| `message` | `Message`, в том числе пустое сообщение |
| `image` | `Image` с исходными пикселями и временем захвата |
| `bytes` | `Bytes`, включая буфер нулевой длины |
| `tensor` | `Tensor`, включая срез с исходными шагами |
| `signal` | Один дескриптор `StreamBlock` текущего режима и поколения |

| Вызов | Результат | Поведение |
|---|---|---|
| `Channel.get(id)` | Объект канала | Синхронно открывает опубликованный канал. Скрытый или неизвестный ID вызывает `ReferenceError`. |
| `Message.builder()` | Builder | Создаёт builder с пустым набором полей. |
| `builder.setField(name, value)` | Тот же builder | Привязывает `Bytes`, `Image` или дескриптор сигнального блока к строковому имени. Повторный вызов заменяет поле builder. Недопустимый аргумент синхронно вызывает `TypeError`. |
| `builder.build()` | Сообщение | Фиксирует набор именованных полей и удерживает ссылки на их ресурсы. |
| `message.getField(name)` | Ресурс поля или `undefined` | Возвращает локальную обёртку над теми же байтами, пикселями или сэмплами. Для отсутствующего имени возвращает `undefined`. |
| `channel.type`, `channel.canClose` | Строка и boolean, только для чтения | Итоговый тип и право завершить канал. |
| `channel.send(value)` | `Promise<void>` | При `block` ждёт места или прямой передачи читателю. Неверный тип отклоняет Promise с `TypeError` до изменения очереди. |
| `channel.recv()` | Promise со значением | Ждёт поступления данных. |
| `channel.tryRecv()` | Значение или `undefined` | Пустой открытый канал возвращает `undefined`. |
| `channel.close()` | `undefined` | Синхронно и окончательно закрывает запись. При `canClose === false` выбрасывает `TypeError`. |

Закрытие действует на всех участников. Накопленные элементы доступны до исчерпания. Ожидающие и последующие записи, а после исчерпания и чтения, завершаются с `ChannelClosedError extends Error`. `send()` и `recv()` отклоняют Promise, `tryRecv()` выбрасывает исключение синхронно. В ошибке есть `name`, `message`, `channelId`, `channelType`, `operation` (`send`, `recv` или `tryRecv`) и `generation` (`bigint` для `signal`, иначе `undefined`). Отмена и отказ оборудования остаются отдельными ошибками.

У обычного канала без входящих `pipe` доступен повторяемый `close()`. Право закрытия не меняется после закрытия. Выход или перезапуск инстанса сохраняет очередь и её состояние. При нескольких отправителях приложение согласует, кто закрывает канал. Назначение `pipe` закрывается после последней доставки всех входящих маршрутов. Прямые отправители в него также получают ошибку закрытия.

Поколение `signal` завершает граф. `Channel.get(id)` до первого успешного старта привязывается к первому поколению. После перезапуска получите новый дескриптор. Старый сохраняет исходное поколение и его результат. При миграции уберите `getField("block")` и обработайте EOF вместо проверки на `null`. Обрабатывайте исключение только вокруг чтения, чтобы не скрыть ошибки последующей обработки.

```js
const input = Channel.get("pcm");
for (;;) {
    let block;
    try {
        block = await input.recv();
    } catch (e) {
        if (e instanceof ChannelClosedError) break;
        throw e;
    }
    console.log("PCM frames", block.frames);
}
```

У дескриптора доступны `format` (например, `"CS8"`), `channels`, `sampleRateHz`, `discontinuity` и точные целые `frames`, `position`, `generation` типа `bigint`. При наличии соответствующих метаданных доступны `centerHz` для I/Q, `timeNs` и `lostFrames` типа `bigint`, а также пара `zeroCode` и `fullScale`. Обёртка удерживает буфер пула. Её можно передать в `setField` без копирования сэмплов. Метод `toUint8Array()` создаёт независимую копию фактически опубликованных байтов. [Биндинг блока](../crates/runtime/src/bindings/message/block.rs)

Секция `[[pipe]]` с полями `src` и `dst` закрепляет чтение источника за маршрутом. Если источник опубликован в JS, его `send()` подтверждает приём источником. На этом же дескрипторе `recv()` отклоняет Promise, а `tryRecv()` синхронно выбрасывает `TypeError` с ID канала. Заполненное назначение с политикой `block` задерживает доставку одного сообщения во все ветки, включая ветки с политикой `drop`. [Пример конфигурации и JS](ai/channel.md#пример-маршрута)

Именованные поля доставляются вместе через `recv()` и `tryRecv()`. Сообщение занимает одно место в буфере независимо от числа полей. Его можно пересылать без вызова `Codec`: байты и пиксели остаются в тех же хранилищах. При вытеснении или отмене ожидающей отправки канал освобождает свои ссылки на все поля. [План Channel](ai/channel.md)

После завершения отправителя сообщение сохраняется в очереди. Повторная отправка использует те же поля. Для передачи экземпляра класса модуль явно кодирует его состояние и восстанавливает его у получателя. [Пример VA](../examples/project/va/src/lib/vehicle/message.js)

```js
// В отправляющем инстансе
await Channel.get("events").send(Message.builder().setField("value", Codec.marshal("ready")).build());

// В принимающем инстансе
const event = await Channel.get("events").recv();
console.log(Codec.unmarshal(event.getField("value")));
```

## Instance и console

| Вызов | Результат | Поведение |
|---|---|---|
| `Instance.getVar(name)` | JS-значение или `undefined` | Читает параметр из конфигурации группы инстансов. TOML-массивы и таблицы доступны как массивы и объекты, даты и время — как строки. |
| `Instance.isRunning()` | `boolean` | Возвращает `false`, когда инстанс получил сигнал остановки. |
| `console.log(...args)` | `undefined` | Преобразует аргументы в строки, соединяет пробелом и пишет одну запись уровня `info`. |

Работающий пример обмена сообщениями и проверки сигнала остановки находится в [examples/project/pp](../examples/project/pp).
