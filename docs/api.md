# JS API Spore

Документация переезжает в [справочник встроенных API](modules/index.md). Новые страницы охватывают [рантайм](modules/runtime/index.md) и [обмен сообщениями](modules/messaging/index.md). Для остальных разделов настройки временно собраны [в конце этой страницы](#resource-settings). Перейти к нужному ресурсу можно из [карты конфигурации](config.md#declaration-map).

Каждый инстанс выполняет JS-модуль в собственном контексте. По умолчанию рантайм регистрирует глобальные имена из таблицы. [Списки возможностей](ai/js-context.md#пример-конфигурации) в `[module.js]` и `[instance.js]` позволяют ограничить их до загрузки кода. Явный `capabilities = []` оставляет только стандартный JS. Ими можно пользоваться без импорта. Объекты тома, файла, канала, сообщения и кадра модуль получает во время выполнения. [Регистрация биндингов](../crates/runtime/src/bindings/mod.rs)

| Глобальное имя | Точка входа | Назначение |
|---|---|---|
| [`SporeError`](#sporeerror) | `error instanceof SporeError` | Общий класс ошибок runtime. |
| `Access` | `Access.current()` | Проверка прав на агентов, инструменты, тома, модели, каналы, HTTP-клиенты, БД и метрики. |
| `Metric` | `Metric.get(id)`, `Metric.createRegistry(options?)` | Реестры, прикладные метрики и экспорт в Prometheus. |
| [`Memory`](#memory) | `Memory.get(id)`, `Memory.builder()`, `task.memory.get(id)` | Именованная память, локальные черновики и их подключение к задаче. |
| [`MemoryEntry`](#memory) | `MemoryEntry.builder()`, `entries.create()`, `entries.get()`, `entries.find()` | Запись выбранной области памяти. |
| `Database` | `Database.get(id)`, `Database.init()`, `Database.connect(url, options?)` | Именованная сессия или собственное подключение к SurrealDB. |
| `DatabaseValue` | `DatabaseValue.recordId(table, key)`, `DatabaseValue.recordRange(table, start, end, options?)` | Типизированные адреса записей. |
| `Volume` | `Volume.get(id)` | Класс со статическим методом выбора тома. Экземпляр предоставляет `get` и `find`. |
| `HttpClient` | `HttpClient.get(id)` | Именованный клиент HTTP(S) и WebSocket. |
| `WebSocketSession` | `client.connectWebSocket(path)`, аргумент callback в `request.upgradeWebSocket(callback)` | Обмен сообщениями по открытому соединению. |
| `Grabber` | `Grabber.builder()` | Чтение кадров из файла или RTSP. |
| `Recorder` | `Recorder.builder()` | Запись кадров в файл или публикация в RTSP. |
| `Image` | `Image.decode(bytes)`, `Image.fromTensor(tensor, {layout})` | Создание RGB8-кадра из JPEG или тензора. |
| `Tensor` | `Tensor.fromShape(shape, options)`, `Tensor.fromTypedArray(values, shape)` | Неизменяемый многомерный массив на CPU. |
| [`Agent`](#agent) | `Agent.get(id)`, `agent.find(options?)` | Чтение описаний локальных и внешних агентов. |
| [`Context`, `Task`](#context-и-task) | `Context.builder()`, `Task.builder()` | Регистрация диалогов, задач и подзадач в реестре Spore. |
| [`Event`](#события-задачи) | `task.events`, `task.messages` | Журнал, подписки и входные сообщения. |
| [`Tool`](#tool) | `Tool.get(id)` | Описание и вызов локального или [внешнего инструмента MCP](#внешний-инструмент-mcp). |
| `Model` | `Model.get(id)` | Доступ к ONNX или внешней модели по ID. |
| `Canvas` | `Canvas.builder()` | Обрезка, рамки и текст. |
| `Codec` | `Codec.marshal(value)`, `Codec.unmarshal(bytes)` | Синхронное преобразование метаданных в JSON в UTF-8 и обратно. |
| `Bytes` | `Bytes.copyFrom(view)` | Неизменяемый буфер байтов. |
| `SignalDevice` | `SignalDevice.get(id)` | Частота приёма и полудуплексная передача через SoapySDR. |
| `SignalGraph` | `SignalGraph.get(id)` | Запуск, остановка и ожидание именованного сигнального графа. |
| `SignalProcessor` | `SignalProcessor.get(id)` | Управление переменными экземпляра DSP-плагина. |
| `Channel` | `Channel.get(id)` | Типизированный обмен и закрытие канала. |
| `AudioInput`, `AudioOutput` | `AudioInput.get(id)`, `AudioOutput.get(id)` | Прямой захват или воспроизведение PCM. |
| `Message` | `Message.builder()` | Создание сообщения для отправки в канал. |
| [`Instance`](#instance-и-console) | `Instance.getVar(name)`, `Instance.isRunning()` | Параметры и сигнал остановки текущего инстанса в [пуле](#пул-инстансов). |
| `console` | `console.log(...args)` | Запись строки в журнал рантайма. |

## SporeError

Ошибки Spore наследуют `SporeError` и встроенный `Error`. Для выбора обработчика используйте `instanceof`. Поле `name` содержит конкретный класс, `code` сохраняет строковый идентификатор. Поля `source`, `message`, `retryable`, `details` и необязательное `cause` описывают сбой. Класс определяется кодом даже при вызове через другую подсистему. Например, `DATABASE_TIMEOUT` всегда даёт `DatabaseTimeoutError`.

```js
try {
    await run();
} catch (error) {
    if (error instanceof ModelWorkerError) reportWorkerFailure(error);
    else if (error instanceof ModelError) reportModelFailure(error);
    else throw error;
}
```

Журнал сохраняет имена конкретных классов каждого звена `cause`. При чтении записей прежнего формата Spore восстанавливает классы по кодам. Для неизвестного кода старой записи сохраняется прежний базовый класс. Неизвестный класс или несовпадение конкретного класса с кодом делает запись некорректной.

### Коды и классы

`A2AError`, `ArtifactError` и `RecoveryError` наследуют `AgentError`. Остальные базовые классы таблицы наследуют `SporeError`. Класс `ChannelClosedError` доступен при включённом API каналов. Коды событий и хуков могут передаваться как строки без создания исключения.

| Код | Класс | Родитель |
|---|---|---|
| `A2A_CANCEL_UNSUPPORTED` | `A2ACancelUnsupportedError` | `A2AError` |
| `A2A_FORK_UNSUPPORTED` | `A2AForkUnsupportedError` | `A2AError` |
| `A2A_HTTP_ERROR` | `A2AHttpError` | `A2AError` |
| `A2A_INVALID_RESPONSE` | `A2AInvalidResponseError` | `A2AError` |
| `A2A_NOT_CANCELABLE` | `A2ANotCancelableError` | `A2AError` |
| `A2A_NO_INTERFACE` | `A2ANoInterfaceError` | `A2AError` |
| `A2A_REJECTED` | `A2ARejectedError` | `A2AError` |
| `A2A_RPC_ERROR` | `A2ARpcError` | `A2AError` |
| `A2A_SEND_UNKNOWN` | `A2ASendUnknownError` | `A2AError` |
| `A2A_SHUTDOWN` | `A2AShutdownError` | `A2AError` |
| `A2A_STREAM_INTERRUPTED` | `A2AStreamInterruptedError` | `A2AError` |
| `A2A_TASK_FAILED` | `A2ATaskError` | `A2AError` |
| `A2A_TRANSPORT_ERROR` | `A2ATransportError` | `A2AError` |
| `A2A_UNSUPPORTED_PART` | `A2AUnsupportedPartError` | `A2AError` |
| `A2A_UNSUPPORTED_STATE` | `A2AUnsupportedStateError` | `A2AError` |
| `AGENT_ACCESS_DENIED` | `AgentAccessDeniedError` | `AgentError` |
| `AGENT_BUSY` | `AgentBusyError` | `AgentError` |
| `AGENT_DISPOSED` | `AgentDisposedError` | `AgentError` |
| `AGENT_DRAINING` | `AgentDrainingError` | `AgentError` |
| `AGENT_ID_IN_USE` | `AgentIdInUseError` | `AgentError` |
| `AGENT_NOT_READY` | `AgentNotReadyError` | `AgentError` |
| `AGENT_PERSISTENT` | `AgentPersistentError` | `AgentError` |
| `AGENT_START_DENIED` | `AgentStartDeniedError` | `AgentError` |
| `CONTEXT_BUSY` | `ContextBusyError` | `AgentError` |
| `CONTEXT_OVERFLOW` | `ContextOverflowError` | `AgentError` |
| `DELEGATE_ACCESS_DENIED` | `DelegateAccessDeniedError` | `AgentError` |
| `DELEGATE_CANCELLED` | `DelegateCancelledError` | `AgentError` |
| `EVENT_STREAM_OVERFLOW` | `EventStreamOverflowError` | `AgentError` |
| `FORK_ACCESS_DENIED` | `ForkAccessDeniedError` | `AgentError` |
| `FORK_CANCELLED` | `ForkCancelledError` | `AgentError` |
| `INPUT_HANDLER_CANCELED` | `InputHandlerCanceledError` | `AgentError` |
| `INPUT_HANDLER_FAILED` | `InputHandlerError` | `AgentError` |
| `QUEUE_FULL` | `QueueFullError` | `AgentError` |
| `RUN_ACCESS_DENIED` | `RunAccessDeniedError` | `AgentError` |
| `RUN_CANCELLED` | `RunCancelledError` | `AgentError` |
| `STEP_ACCESS_DENIED` | `StepAccessDeniedError` | `AgentError` |
| `STEP_CANCELLED` | `StepCancelledError` | `AgentError` |
| `STEP_LIMIT` | `StepLimitError` | `AgentError` |
| `STORAGE_LIMIT` | `StorageLimitError` | `AgentError` |
| `TASK_CLOSED` | `TaskClosedError` | `AgentError` |
| `TASK_EXPIRED` | `TaskExpiredError` | `AgentError` |
| `TASK_INVALID_STATE` | `TaskInvalidStateError` | `AgentError` |
| `TASK_NOT_FOUND` | `TaskNotFoundError` | `AgentError` |
| `TEMPORARY_AGENT_LIMIT` | `TemporaryAgentLimitError` | `AgentError` |
| `TIME_LIMIT` | `TimeLimitError` | `AgentError` |
| `TOKEN_LIMIT` | `TokenLimitError` | `AgentError` |
| `TOOL_CALL_LIMIT` | `ToolCallLimitError` | `AgentError` |
| `ARTIFACT_CORRUPT` | `ArtifactCorruptError` | `ArtifactError` |
| `ARTIFACT_DELETED` | `ArtifactDeletedError` | `ArtifactError` |
| `ARTIFACT_DELETE_FAILED` | `ArtifactDeleteError` | `ArtifactError` |
| `ARTIFACT_INDEX_FAILED` | `ArtifactIndexError` | `ArtifactError` |
| `ARTIFACT_INITIATOR_UNSUPPORTED` | `ArtifactInitiatorUnsupportedError` | `ArtifactError` |
| `ARTIFACT_IN_USE` | `ArtifactInUseError` | `ArtifactError` |
| `ARTIFACT_NOT_FOUND` | `ArtifactNotFoundError` | `ArtifactError` |
| `ARTIFACT_NOT_TEXT` | `ArtifactNotTextError` | `ArtifactError` |
| `ARTIFACT_READ_FAILED` | `ArtifactReadError` | `ArtifactError` |
| `ARTIFACT_REMOTE_UNSUPPORTED` | `ArtifactRemoteUnsupportedError` | `ArtifactError` |
| `ARTIFACT_TOO_LARGE` | `ArtifactTooLargeError` | `ArtifactError` |
| `ARTIFACT_WRITE_FAILED` | `ArtifactWriteError` | `ArtifactError` |
| `DATABASE_OUTCOME_UNKNOWN` | `DatabaseOutcomeUnknownError` | `DatabaseError` |
| `DATABASE_READ_FAILED` | `DatabaseReadError` | `DatabaseError` |
| `DATABASE_TIMEOUT` | `DatabaseTimeoutError` | `DatabaseError` |
| `DATABASE_UNAVAILABLE` | `DatabaseUnavailableError` | `DatabaseError` |
| `DATABASE_WRITE_FAILED` | `DatabaseWriteError` | `DatabaseError` |
| `ACCESS_DENIED` | `AccessDeniedError` | `SporeError` |
| `CHANNEL_CLOSED` | `ChannelClosedError` | `SporeError` |
| `HOOK_DENIED` | `HookDeniedError` | `SporeError` |
| `JS_PENDING_LIMIT` | `JsPendingLimitError` | `JsError` |
| `JS_TIMER_LIMIT` | `JsTimerLimitError` | `JsError` |
| `MEMORY_ENTRY_LIMIT` | `MemoryEntryLimitError` | `MemoryError` |
| `MEMORY_ENTRY_NOT_FOUND` | `MemoryEntryNotFoundError` | `MemoryError` |
| `MEMORY_ENTRY_PINNED` | `MemoryEntryPinnedError` | `MemoryError` |
| `MEMORY_ENTRY_TOO_LARGE` | `MemoryEntryTooLargeError` | `MemoryError` |
| `MEMORY_EXTRACTION_SKIPPED` | `MemoryExtractionSkippedError` | `MemoryError` |
| `MEMORY_EXTRACTION_TIMEOUT` | `MemoryExtractionTimeoutError` | `MemoryError` |
| `MEMORY_INVALID_SOURCE` | `MemoryInvalidSourceError` | `MemoryError` |
| `MEMORY_LOCAL_LINK_UNSUPPORTED` | `MemoryLocalLinkUnsupportedError` | `MemoryError` |
| `MEMORY_RELATION_CYCLE` | `MemoryRelationCycleError` | `MemoryError` |
| `MEMORY_RELATION_NOT_FOUND` | `MemoryRelationNotFoundError` | `MemoryError` |
| `MEMORY_SEARCH_UNAVAILABLE` | `MemorySearchUnavailableError` | `MemoryError` |
| `MEMORY_STORAGE_LIMIT` | `MemoryStorageLimitError` | `MemoryError` |
| `MEMORY_VERSION_CONFLICT` | `MemoryVersionConflictError` | `MemoryError` |
| `MODEL_ACCESS_DENIED` | `ModelAccessDeniedError` | `ModelError` |
| `MODEL_AUTH_FAILED` | `ModelAuthError` | `ModelError` |
| `MODEL_CANCELLED` | `ModelCancelledError` | `ModelError` |
| `MODEL_EMBEDDING_DIMENSION_MISMATCH` | `ModelEmbeddingDimensionMismatchError` | `ModelError` |
| `MODEL_INVALID_INPUT` | `ModelInvalidInputError` | `ModelError` |
| `MODEL_INVALID_JSON` | `ModelInvalidJsonError` | `ModelError` |
| `MODEL_INVALID_REQUEST` | `ModelInvalidRequestError` | `ModelError` |
| `MODEL_INVALID_RESPONSE` | `ModelInvalidResponseError` | `ModelError` |
| `MODEL_NOT_FOUND` | `ModelNotFoundError` | `ModelError` |
| `MODEL_QUEUE_FULL` | `ModelQueueFullError` | `ModelError` |
| `MODEL_RATE_LIMIT` | `ModelRateLimitError` | `ModelError` |
| `MODEL_REFUSAL` | `ModelRefusalError` | `ModelError` |
| `MODEL_REQUEST_FAILED` | `ModelRequestError` | `ModelError` |
| `MODEL_RUN_FAILED` | `ModelRunError` | `ModelError` |
| `MODEL_SCHEMA_VIOLATION` | `ModelSchemaViolationError` | `ModelError` |
| `MODEL_STREAM_INTERRUPTED` | `ModelStreamInterruptedError` | `ModelError` |
| `MODEL_TIMEOUT` | `ModelTimeoutError` | `ModelError` |
| `MODEL_UNAVAILABLE` | `ModelUnavailableError` | `ModelError` |
| `MODEL_UNSUPPORTED` | `ModelUnsupportedError` | `ModelError` |
| `MODEL_WORKER_FAILED` | `ModelWorkerError` | `ModelError` |
| `RECOVERY_FAILED` | `RecoveryFailedError` | `RecoveryError` |
| `RECOVERY_INITIATOR_UNSUPPORTED` | `RecoveryInitiatorUnsupportedError` | `RecoveryError` |
| `RECOVERY_UNSUPPORTED` | `RecoveryUnsupportedError` | `RecoveryError` |
| `RECOVERY_WRITE_FAILED` | `RecoveryWriteError` | `RecoveryError` |
| `HTTP_MODULE_TIMEOUT` | `HttpModuleTimeoutError` | `TimeoutError` |
| `HTTP_TIMEOUT` | `HttpTimeoutError` | `TimeoutError` |
| `JS_EXECUTION_TIMEOUT` | `JsExecutionTimeoutError` | `TimeoutError` |
| `TASK_WAIT_TIMEOUT` | `TaskWaitTimeoutError` | `TimeoutError` |
| `TOOL_ACCESS_DENIED` | `ToolAccessDeniedError` | `ToolError` |
| `TOOL_CANCELLED` | `ToolCancelledError` | `ToolError` |
| `TOOL_EXECUTION_FAILED` | `ToolExecutionError` | `ToolError` |
| `TOOL_INVALID_ARGUMENTS` | `ToolInvalidArgumentsError` | `ToolError` |
| `TOOL_INVALID_RESULT` | `ToolInvalidResultError` | `ToolError` |
| `TOOL_RESULT_TOO_LARGE` | `ToolResultTooLargeError` | `ToolError` |
| `TOOL_TIMEOUT` | `ToolTimeoutError` | `ToolError` |
| `TOOL_UNAVAILABLE` | `ToolUnavailableError` | `ToolError` |
| `UNKNOWN_TOOL_RESULT` | `UnknownToolResultError` | `ToolError` |

### Условия возникновения

| Базовый или специальный класс | Код | Источник | Когда возникает |
|---|---|---|---|
| `AccessDeniedError` | `ACCESS_DENIED` | `access` | Отказ при проверке права. Сведения о закрытом ресурсе отсутствуют |
| `ChannelClosedError` | `CHANNEL_CLOSED` | `channel` | Чтение исчерпанного закрытого канала или запись в закрытый канал |
| `ModelError` | `MODEL_RUN_FAILED` | `model` | Ошибка запуска ONNX-модели. ID находится в `details.modelId` |
| `ModelError` | `MODEL_WORKER_FAILED` | `model` | Сбой исполнителя ONNX |
| `ModelError` | `MODEL_UNSUPPORTED` | `model` | Запрошенный режим недоступен |
| `ModelError` | `MODEL_ACCESS_DENIED` | `model` | Проверка `beforeModel` запретила запрос агента или завершилась ошибкой |
| `ModelError` | `MODEL_TIMEOUT`, `MODEL_UNAVAILABLE`, `MODEL_AUTH_FAILED`, `MODEL_NOT_FOUND`, `MODEL_RATE_LIMIT`, `MODEL_REQUEST_FAILED` | `model` | Ошибка транспорта или HTTP-статус вне 2xx. Тело ошибки сервера в JS не передаётся |
| `ModelError` | `MODEL_STREAM_INTERRUPTED` | `model` | Поток прервался до получения причины завершения и `[DONE]` |
| `ModelError` | `MODEL_INVALID_RESPONSE`, `MODEL_INVALID_JSON`, `MODEL_SCHEMA_VIOLATION`, `MODEL_REFUSAL` | `model` | Ошибка ответа, некорректный JSON, несоответствие схеме или явный отказ модели |
| `AgentError` | `AGENT_START_DENIED` | `agent` | Временный агент не прошёл `beforeStart`. Его задачи получают статус `rejected` до начала работы |
| `AgentError` | `AGENT_NOT_READY` | `agent` | Субагент ещё проходит проверку создания. Его пока нельзя использовать как родителя или образец |
| `AgentError` | `FORK_ACCESS_DENIED` | `agent` | Проверка `beforeFork` отклонила создание субагента или завершилась ошибкой |
| `AgentError` | `TEMPORARY_AGENT_LIMIT` | `agent` | В runtime закончились места для временных агентов |
| `AgentError` | `AGENT_BUSY`, `AGENT_DISPOSED`, `AGENT_PERSISTENT` | `agent` | У агента есть незавершённая работа или потомки, агент уже освобождён либо задан конфигурацией |
| `AgentError` | `QUEUE_FULL`, `CONTEXT_BUSY`, `AGENT_DRAINING` | `agent` | Отказ в приёме задачи. Причина доступна в `task.error` при статусе `rejected` |
| `AgentError` | `TASK_INVALID_STATE` | `agent` | Команда недопустима в текущем статусе задачи |
| `AgentError` | `DELEGATE_ACCESS_DENIED` | `agent` | Проверка `beforeDelegate` отклонила передачу задачи или завершилась ошибкой |
| `AgentError` | `RUN_ACCESS_DENIED` | `agent` | Проверка `beforeRun` запретила запуск или завершилась ошибкой |
| `AgentError` | `STEP_ACCESS_DENIED` | `agent` | Проверка `beforeStep` запретила шаг или завершилась ошибкой |
| `AgentError` | `STORAGE_LIMIT` | `agent` | Исчерпано место для записей журнала задачи |
| `TimeoutError` | `TASK_WAIT_TIMEOUT` | `agent` | Истёк срок ожидания `task.wait()`. Состояние задачи не меняется |
| `TimeoutError` | `HTTP_MODULE_TIMEOUT` | `http` | Истёк срок проверки HTTP-модуля при старте сервера. Ошибку получает runtime |

Для этих кодов `retryable` равен `false`. Ошибки аргументов и поиска объектов по-прежнему могут быть `TypeError` и `ReferenceError`. Пользовательское исключение с таким классом остаётся пользовательским.

## Выбор JS API

```toml
[[module]]
name = "worker"
entrypoint = "worker.js"
[module.js]
capabilities = ["message", "channel", "console"]

[[instance]]
id = "processor"
module = "worker"
[instance.js]
capabilities = ["message"]
```

В этой группе доступны `Message` и необходимые для полей типы `Bytes`, `Image` и `Tensor`. Каналы и консоль отключены, включая импортированные модули. Группа без списка наследует возможности модуля. Неизвестные имена и попытки расширить набор отклоняются при загрузке конфигурации. Доступ к отдельным ресурсам по ID регулирует `Access`.

В `[module.js.limits]` и `[instance.js.limits]` можно ограничить глубину вызовов, время исполнения, число нативных операций, таймеров и импортов, суммарный размер загружаемого кода. Группа наследует настройки модуля и может уменьшить пределы.

```toml
[instance.js.limits]
max_call_depth = 128
execution_timeout = "30s"
max_pending_operations = 100
max_timers = 20
max_imports = 50
max_source_size = "1MB"
```

Таймаут относится ко всему запуску инстанса. Для постоянно работающего инстанса без срока завершения оставьте этот параметр незаданным и на уровне модуля, и на уровне группы. Синхронный код может задержать обработку таймаута. Для модулей и хуков нет принудительной остановки синхронного цикла или лимита памяти на контекст. [Отдельный процесс](ai/js-context.md#эксперимент-с-отдельным-процессом) проверен только в тестах. `max_source_size` учитывает точку входа и загруженные JS- и JSON-модули. Можно указать число байтов или строку с единицей `B`, `KB` или `MB`. Повторный импорт из кеша не расходует лимит. [Правила подсчёта и коды ошибок](ai/js-context.md#лимиты-и-метрики).

## Готовность инстанса

Перед созданием среды инстанса runtime последовательно вызывает проверки `beforeStart`. Каждая получает неизменяемый снимок события с `event.name === "beforeStart"` и `event.phase === "before"`. Верните `event.allow()` или `undefined`, чтобы продолжить. Для запрета обязательно **верните** `event.deny("причина")`. Сам вызов метода только создаёт решение.

Отказ (`HOOK_DENIED`), исключение, таймаут или любое другое возвращённое значение прерывают цепочку. Попытка запуска считается неудачной. Политика `restart` группы определяет, будет ли новая попытка с новым ID и повторной проверкой. Сигнал остановки во время проверки завершает попытку без ошибки. Для `before_start` запрещён `background = true`.

После успешных проверок, создания среды и разбора входного файла runtime вызывает `afterReady` один раз за запуск инстанса. В этот момент ещё не выполнялся код модуля инстанса и не проверены его импорты. При перезапуске меняется `event.instance.id`. Идентификатор группы остаётся прежним.

При работе в [пуле инстансов](ai/exec-pool.md#1-конфигурация) хуки запуска выполняются в runtime с правами инстанса. Пока `afterReady` ожидает асинхронную операцию, другие инстансы на том же рабочем потоке могут продолжать выполнение. Возможности JS для хука и входного модуля задаются отдельно.

```toml
[[module]]
name = "telemetry"
entrypoint = "telemetry.js"

[[instance]]
id = "workers"
module = "worker"

[instance.hooks]
before_start = [
    { module = "telemetry", handler = "checkStart", capabilities = ["console"] }
]
after_ready = [
    { module = "telemetry", handler = "onReady", capabilities = ["console"], limits = { execution_timeout = "1s" } }
]
```

Модуль `worker` объявляют отдельно. Файл `telemetry.js` экспортирует оба обработчика. В этом примере группа должна иметь право читать том `input`.

```js
export function checkStart(event) {
    if (!Access.current().can("volume:input", "read")) {
        return event.deny("Нет доступа к входным файлам");
    }
    return event.allow();
}

export function onReady(event) {
    console.log(event.instance.groupId, event.instance.id, event.timestamp);
}
```

Каждый обработчик получает отдельную копию события и новый JS-контекст с правами группы, без её переменных. По умолчанию включены доступные модулю обработчика `console` и `bytes`. Явный список заменяет их в пределах возможностей этого модуля. Лимиты наследуются от модуля обработчика. Если срок исполнения нигде не задан, он составляет 5 секунд. Синхронный код может задержать остановку. При подготовке проекта runtime загружает модуль для проверки экспорта, поэтому избегайте побочных эффектов на верхнем уровне.

Обработчики `afterReady` выполняются по порядку. Ошибка или таймаут записываются в журнал, и запуск продолжается. С `background = true` обработчик попадает в общую очередь runtime на 64 уведомления. При переполнении новое уведомление пропускается. При штатном завершении runtime дожидается очереди, при сигнале остановки отменяет ожидание и пропускает оставшиеся уведомления. [Контракт и план расширения](ai/hooks.md).

## Access

[Настройка доступа](ai/access.md#поддержка-в-runtime) задаёт права группы инстансов. В контексте инстанса `Access.current()` возвращает `initiator`, `caller` и `executor` с одним ID запуска. В [HTTP и WebSocket](ai/http.md#доступ-к-обработчикам-http-и-websocket) список `clients` связывает Bearer-токен с `principal:<id>`. Проверенный инициатор сохраняется после `await`. Без списка обработчик получает `anonymous` без назначенных прав.

```js
const access = Access.current();
if (access.can("volume:input", "read")) {
    access.require("volume:output", "write");
}
```

Методы синхронные. `can(resource, action)` возвращает boolean, `require(resource, action)` при отказе выбрасывает `AccessDeniedError`. При отключённой политике поддерживаемые операции разрешены. В режиме `permissive` оба метода показывают решение политики, а саму операцию runtime пропускает даже при отсутствии права. Проверка политики не гарантирует существование ресурса или возможность записи на том только для чтения.

В режиме `strict` [отзыв права из Rust](ai/access.md#отзыв-прав-во-время-работы) действует и на сохранённые JS-объекты. При отзыве `view` на агента ожидающий `task.events.subscribe().next()` завершается с `AccessDeniedError`. Поток A2A закрывается. При отзыве `run` ожидающая запуска задача завершится с `ACCESS_DENIED` при попытке исполнения.

Для временного агента проверяйте `Access.current().can("agent:" + agent.id, "run")`. Для агента из `Agent.builder().setModel(...).build()` право определяется владельцем. Для копии или потомка конфигурационного агента учитываются создатель и права на исходное описание. После освобождения агента чтение ранее полученной задачи по-прежнему требует совпадения инициатора и права просмотра.

Реестр отбирает задачи и контексты текущего инициатора до вызова предиката `find()`. Чужой ID при `get()` даёт `ReferenceError`. При работе с сохранённой ссылкой на задачу runtime повторно проверяет инициатора перед чтением состояния и журнала, управлением и получением событий. Уже выданные данные, например копия `metadata`, остаются в памяти JS. Не храните их в общем состоянии обработчика для разных пользователей.

В `strict` отсутствие всех прав на ID скрывает его за `ReferenceError` при `get`. Для уже полученного объекта отказ вызывает `AccessDeniedError` синхронно либо отклоняет Promise асинхронного метода. Том проверяет `list` при `find`, `read` при чтении, `write` при записи. Модель доступна по ID с правом `view` или `run`. Для запуска требуется `run`. Для `channel:<id>` отправка требует `send`, оба способа чтения требуют `recv`, а закрытие обычного канала требует `manage`.

## Metric

Для `metric:<id>` право `write` разрешает создание и повторное получение метрики через фабрику, изменение значений и регистрацию сборщиков. Для чтения значений, `gather()`, `collect()`, отправки через `push()` и регистрации семейства в другом реестре требуется `read` на исходный реестр. С правом только на чтение используйте `gather()`. У локального реестра из `Metric.createRegistry()` нет собственного правила доступа.

`Metric.get("system")` возвращает глобальный реестр, `Metric.get(id)` выбирает объявленный в `[[metrics]]` реестр. Для неизвестного ID возникает `ReferenceError`. `Metric.createRegistry({prefix?, constLabels?} = {})` создаёт отдельный реестр в памяти. Сохранённые в именованном реестре значения доступны инстансам с правом чтения и переживают перезапуск группы. Вызов фабрики с тем же определением возвращает доступ к общей метрике. Несовместимое определение вызывает исключение.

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

`Metric.capabilities()` возвращает четыре булевых поля. `protobuf` и `push` всегда равны `true`. Поля `process` и `coarseTimer` равны `true` только на Linux. Эти значения показывают поддержку операций. Без [`[system.metrics.push]`](config.md#system-metrics) вызов `registry.push()` отклоняет Promise.

`[system.metrics] enabled = true` включает HTTP на `127.0.0.1:9091`. `GET /metrics` отдаёт `system`, `GET /metrics?registry=va` — только `va`. Неизвестный или закрытый для экспорта реестр даёт HTTP 404, пустой или повторный параметр `registry` — 400. При ошибке JS-коллектора HTTP отдаёт доступные семейства и число пропущенных коллекторов в `spore_scrape_collector_errors`. При выключенном HTTP остаются доступны прикладные метрики и явные привязки встроенных измерений. [Пример с двумя реестрами](../examples/project/metrics/README.md) · [Настройки и семейства метрик](ai/metrics.md)

## Database

Для `database:<id>` права назначаются независимо. В режиме `strict` оба способа подключения к произвольному адресу, `Database.connect()` и `Database.init().connect()`, запрещены.

| Право | Операции |
| --- | --- |
| `read` | `select`, `selectRaw`, `live`, проверка состояния, экспорт, снимок и открытие транзакции только для чтения |
| `write` | Создание, изменение и удаление записей, создание связей, открытие обычной транзакции. Операции записи могут вернуть данные записей |
| `manage` | Произвольный SQL, включая `SELECT` через `query`, `liveQuery`, серверные функции, `db.api()`, импорт, управление сессией и авторизацией |

Производные сессии, `typed()`, транзакции и курсоры сохраняют ID исходной БД. Операции внутри транзакции проверяются отдельно. При подтверждении транзакции и чтении следующего элемента курсора повторно проверяется право открытия.

`Database.get(id)` видит только прикладные подключения из `[[database]]`. [Системная сессия проекта](ai/memory.md#хранение-в-surrealdb) из `[runtime.database]` не имеет JS-идентификатора. Имя физической базы `main` не резервирует одноимённый ID. При старте runtime применяет [миграции схемы агентов и памяти](ai/memory.md#миграции) только через системную сессию.

Рантайм открывает одну сессию внешней SurrealDB на каждый ID из `[[database]]` до запуска инстансов. Повторный `Database.get(id)` из любого инстанса использует эту сессию, включая выбранную базу, авторизацию и переменные. Для независимой работы на том же соединении используйте `await db.forkSession()`. Синхронный поиск неизвестного ID выбрасывает `ReferenceError`. [Реестр](../crates/agent/src/databases.rs) · [Конфигурация](../examples/project/database/config.toml)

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

В [пуле инстансов](ai/exec-pool.md#422-длительные-нативные-вызовы) `volume.find()` освобождает рабочий поток на время обхода каталогов. Фильтр выполняется в исходном JS-контексте. Если при ожидании или между порциями файлов инстанс потерял право `list`, вызов завершается с `AccessDeniedError`.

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

`HttpClient.get(id)` синхронно выбирает клиент из `[[http-client]]`. В режиме `strict` нужно право `request` на `http-client:<id>`. Неизвестный или скрытый ID вызывает `ReferenceError`. Методы `request()` и `connectWebSocket()` проверяют право перед отправкой запроса или установкой соединения. У анонимного HTTP-обработчика в `strict` пока нет назначений. Для клиента с `base_url` можно задать относительный путь или полный URL с теми же схемой, хостом и портом. Клиенту без базы передаётся полный URL. [Параметры клиента](ai/http.md#4-именованные-клиенты)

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

Promise возвращает `status`, `ok`, `headers`, `body: Bytes` и синхронные методы `text()`, `json()`. Свойство `ok` истинно для 2xx. При 3xx клиент возвращает ответ с `Location`, при 4xx и 5xx статус и тело также доступны модулю. Сетевой сбой, ошибка TLS, превышение `timeout` или `max_response_size` отклоняют Promise.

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

HTTP-таймаут ограничивает рукопожатие. Для открытых входящих соединений действуют отдельная квота `max_sessions` и лимит одного сообщения `max_message_size`. Для исходящей сессии размер сообщения в обоих направлениях ограничен настройкой клиента `max_response_size`.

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

## Memory

[Пример с двумя запусками Spore](../examples/project/agent/README.md#общая-память-после-перезапуска) показывает, как поддержка сохраняет расписание в общей области, а диспетчер читает его в новом диалоге. Для этого достаточно зарегистрировать задачу через `agent.tasks.create()`. Вызывать модель для чтения или записи не требуется. При недоступности настроенной системной БД запуск завершается до выполнения JS.

[Системная БД проекта](ai/memory.md#хранение-в-surrealdb) обязательна для `[[memory]]`. Ресурс доступен JS-модулю без агента и без доступа к `Database`. При явном списке `capabilities` включите `"memory"`, для работы с задачами добавьте `"agent"`.

```toml
[runtime.database]
endpoint = "ws://localhost:8000"

[[memory]]
id = "notes"
```

```js
const notes = Memory.get("notes");
console.log(notes.id);
```

При старте Spore создаёт недостающие записи `memory` одной транзакцией. Повторный запуск с тем же ID сохраняет время создания, области и версии знаний. Неактивный ресурс останавливает запуск. Удаление объявления из конфигурации закрывает доступ из JS и оставляет данные в БД.

Фрагмент для локального `[[agent]]` подключает ресурс к задачам агента.

```toml
[[agent.memory]]
id = "notes"
scope = "shared"
access = "read"
recall = "manual"
```

```js
const task = Agent.get("helper").tasks.get(taskId);
const view = task.memory.get("notes");
console.log(view.id, view.scope, view.access);
```

Оба `get()` синхронные. Для постоянной памяти они проверяют состояние ресурса в БД при каждом обращении. Неизвестный или скрытый ID даёт `ReferenceError`. В режиме `strict` для видимости `Memory.get()` нужно хотя бы одно право на ресурс `memory:notes`. Поддерживаются правила `read`, `write`, `delete`, `manage` и `clone`. Само подключение к агенту не выдаёт прав.

Поле `recall` в `[[agent.memory]]` управляет [подбором знаний для модели](ai/memory.md#подбор-знаний-для-модели). По умолчанию действует `manual`. Режим `auto` ищет совпадения по тексту задания и каждого нового ответа через `task.send()`. После вызова инструмента он перепроверяет выбранные версии. Режим `always` заново выбирает актуальные записи перед каждым запросом. Оба режима работают и при `tools = []`. Для одного подключения можно ограничить число записей через `max_entries` и объём через `max_tokens`. Записи передаются целиком с ID памяти, ID записи, версией, ключом и содержимым.

Для `task.memory.get()` с именованным ресурсом нужны `view` агента и `read` памяти. В задаче доступны подключения её владельца и [явно переданный объект](#временная-память-задачи). При делегировании учитывается также исполнитель. Режим `read-write` требует разрешения на запись у всех участников и в версиях подключений, закреплённых за задачей. Хендл показывает результат проверки на момент получения. [Выбор области](ai/memory.md#выбор-области-в-задаче) учитывает проверенного инициатора. Чтение хендла не создаёт область.

`agent.fork()` передаёт подключения для чтения. У независимых агентов область `agent` разная, а потомок читает область исходного агента. Для `user` требуется проверенный `principal`. Инстанс не может выбрать пользователя через `task.metadata`.

`Memory.get("notes").entries` открывает общую область. Через `notes.scopes` доступны только явно именованные области. Синхронный `scopes.create(id)` требует `manage` и отклоняет повторное создание. Для `scopes.get(id)` и `scopes.find({ filter })` нужно право `read`.

```js
const notes = Memory.get("notes");
const draft = MemoryEntry.builder()
    .setKey("hours")
    .setContent({ open: 9, close: 18 })
    .setTags(["warehouse"])
    .build();

const saved = await notes.entries.create(draft);
console.log(notes.entries.get(saved.id).content.open);
const hours = notes.entries.find({ key: "hours", filter: e => e.kind === "semantic" });
```

Та же коллекция `entries` есть у `notes.scopes.get(id)` и `task.memory.get("notes")`. Задача получает одну область без доступа к списку соседних. Автоматическая область появляется вместе с первой успешной записью. После делегирования операции через ранее полученные объекты учитывают права нового исполнителя.

- `await entries.create(draft)` требует `write` и возвращает `MemoryEntry` с новым `id` и `version === 1`. Совпадающие ключи разрешены. Для задачи дополнительно нужно подключение `read-write`.
- `setContent(value)` обязателен и принимает текст или JSON, включая `null`. Необязательны `setKey`, `setKind` (по умолчанию `"semantic"`), `setTags` (массив строк), `setMetadata` (объект), `setImportance` (по умолчанию `1`) и `setExpiresAt` (миллисекунды Unix).
- `entries.get(id)` и `entries.find()` синхронные, требуют `read`. Чужой или отсутствующий ID даёт `ReferenceError`. В `find({ key, filter })` оба параметра необязательны. БД отбирает текущие версии по точному ключу, затем JS вызывает синхронный фильтр с результатом `boolean`.
- Поля `key`, `kind`, `content`, `tags`, `metadata`, `importance`, `version`, `createdAt`, `updatedAt` и `expiresAt` читаются из БД при каждом обращении. Время указано в миллисекундах Unix. Отсутствующие `key` и `expiresAt` возвращают `undefined`.

### Фоновое извлечение знаний

Включается для конкретного `[[memory]]`. У агента должно быть подключение `[[agent.memory]]` с `access = "read-write"`. В строгом режиме нужны права чтения и записи памяти и запуска модели извлечения.

```toml
[memory.extraction]
enabled = true
model = "chat"
instruction = "Запоминай только устойчивые предпочтения пользователя."

[memory.extraction.limits]
max_tokens = 4096
timeout = "30s"
max_concurrent_tasks = 1
```

После успешного завершения задачи Spore отправляет модели текст публичных реплик пользователя и ассистента. Для конфиденциальных задач задайте `Task.builder().setMetadata({sensitive: true})`. Это исключает фоновое извлечение. Наличие секретов в обычном тексте автоматически не проверяется.

`task.wait()` не ждёт записи знаний. Новые факты появляются в `task.memory.get(id).entries.find()` со ссылкой `source.messageId` на реплику пользователя. Повтор ключа добавляет отдельную запись. Ошибка [извлечения](ai/memory.md#фоновое-извлечение) не меняет результат задачи.

### Временная память задачи

`Memory.builder()` создаёт черновик в оперативной памяти процесса. Для него достаточно возможности JS `memory`. Подключение к SurrealDB и секция `[[memory]]` не требуются.

```js
const scratch = Memory.builder().setId("scratch").setMaxEntries(50).build();
const request = Task.builder().setMessage("Сопоставь результаты").setMemory(scratch).build();
const task = agent.tasks.create(request);
const notes = task.memory.get("scratch");

await notes.entries.create(
    MemoryEntry.builder().setKey("stage").setContent("Сверка").build()
);
await agent.run(task).wait();

// После завершения доступ сохраняется через исходный объект.
console.log(scratch.entries.find({ key: "stage" }).map(entry => entry.content));
```

- `setId(id)` обязателен. Укажите непустое имя без `*`. ID объявленного ресурса или доступного частного снимка занят. `Memory.get(id)` не открывает черновики.
- `setMaxEntries(n)` задаёт положительный целочисленный лимит записей. По умолчанию он равен 100. При заполнении новая запись отклоняется с `MEMORY_ENTRY_LIMIT`. Обновление сохраняет версии в той же записи. После удаления место освобождается.
- Каждый `build()` создаёт отдельный черновик даже при одинаковом ID. Для общей работы передайте один объект нескольким задачам. Для независимой копии данных используйте `await scratch.clone()`. Копия получает новый ID и остаётся локальной.
- В `task.memory.get(id)` черновик имеет `scope === "local"` и `access === "read-write"`. Работают версии, фильтры, текстовый поиск и связи внутри черновика. Режимы `fulltext`, `vector`, `hybrid` дают `MEMORY_SEARCH_UNAVAILABLE`. Ссылки на сообщения и артефакты отклоняются с `MEMORY_LOCAL_LINK_UNSUPPORTED`.
- `Task.builder().setMemory(memory)` задаёт одно дополнительное подключение. Повторный вызов заменяет выбор для следующего `build()`. Подзадачи не наследуют его. Для доступа через задачу требуются права на просмотр задачи и её агентов. Завершение, ошибка или отмена снимают привязку и закрывают доступ через ранее полученные объекты задачи. Другие задачи и исходный черновик остаются доступны. После перезапуска привязка и локальные данные теряются.
- Модель получает доступ только через разрешённые [инструменты чтения](#инструменты-чтения-памяти) и [записи](#инструменты-записи-в-память). Без `[[agent.memory]]` перечислите нужные функции явно в `agent.tools`. Автоматического подбора из черновика нет. Модель может включить прочитанные сведения в ответ, который сохраняется в истории.
- В задачу с системной БД можно передать и частный [снимок SurrealDB](#снимок-памяти) из создавшего его JS-контекста. Временной будет привязка общей области снимка. Изменения в самом снимке сохраняются в БД. Настроенные ресурсы подключайте через `[[agent.memory]]`. Передавать представление другой задачи в `setMemory()` нельзя.

Создание задачи у внешнего агента и делегирование по внешнему A2A с таким подключением отклоняются до отправки с `AccessDeniedError`.

### Снимок памяти

`await memory.clone()` создаёт в SurrealDB независимую копию и возвращает новый `Memory`. Метод не принимает аргументов. В режиме `strict` нужны `read` и `clone` на исходном ресурсе.

```js
const original = Memory.get("notes");
const copy = await original.clone();
const [hours] = copy.entries.find({ key: "hours" });
if (hours) await hours.update({ close: 21 });
console.log(copy.id, Memory.get(copy.id).entries.find().length);
```

- `Memory.get(id).clone()` копирует общую область и все именованные области, включая пустые. Области пользователей и агентов в такой снимок не входят.
- `task.memory.get(id).clone()` копирует только область задачи. Её записи и связи становятся доступны через `copy.entries` и `copy.relations`. В режиме `strict` право копирования должно быть у вызывающего кода и участвующих агентов. Подключение `read` достаточно, если эти права выданы.
- ID записей и связей внутри областей сохраняются. Снимок включает историю версий, сроки, закрепления, векторы, источники и ссылки на конкретные версии артефактов. При чтении источников и файлов действуют обычные проверки доступа.
- Создавший JS-контекст получает все права на копию. Доступ к оригиналу остаётся прежним. В этом контексте копию можно повторно открыть через `Memory.get(copy.id)`. Передача одной строки ID другому контексту не выдаёт доступа.
- Копия остаётся в БД. Для открытия после перезапуска укажите полученный ID в `[[memory]]` и настройте права. Автоматической очистки снимков пока нет.

[Транзакция снимка](ai/memory.md#независимый-снимок-памяти) фиксирует все данные на один момент. При ошибке до фиксации изменения откатываются. Если подтверждение потеряно, возможна ошибка `DATABASE_OUTCOME_UNKNOWN`. Перед повтором проверьте `memory.cloned_from` и `memory.cloned_at` в системной БД, поскольку новый вызов создаёт отдельную копию.

### Поиск по памяти

`entries.find({ query, ... })` возвращает `Promise<MemoryEntry[]>`. Результат без совпадений — пустой массив. Без `query` и `relatedTo` выборка остаётся синхронной. Для поиска нужно право `read` на память. Область определяется коллекцией `entries`.

```js
const entries = task.memory.get("notes").entries;
const matches = await entries.find({
    query: "склад москва",
    mode: "fulltext",
    filter: entry => entry.tags.includes("warehouse"),
    threshold: 0.25,
    limit: 5
});
```

| Параметр | Поведение |
|---|---|
| `query` | Непустая строка. Пробелы по краям удаляются. Режимы `text` и `fulltext` ищут по `content` без учёта регистра. |
| `mode: "text"` | По умолчанию. Ищет подстроку в тексте или в строковом представлении JSON в SurrealDB. |
| `mode: "fulltext"` | Требует все слова запроса в любом порядке. Использует полнотекстовый индекс, включая вложенные значения JSON. |
| `mode: "vector"` | Сравнивает векторы запроса и содержимого записи. Оценка равна `(1 + cosine) / 2`. |
| `mode: "hybrid"` | Среднее арифметическое оценок `vector` и `fulltext`. Если совпадения по словам нет, текстовая часть равна 0. |
| `key`, `filter` | Точное совпадение ключа и синхронный фильтр с результатом `boolean`. Ошибка фильтра отклоняет Promise. |
| `threshold` | Минимальная оценка включительно от 0 до 1. По умолчанию 0. |
| `limit` | Неотрицательное целое число результатов. Без параметра возвращаются все совпадения. |

Точное совпадение получает 1, совпадение в начале строки — 0,75, прочее вхождение подстроки — 0,5. В режиме `fulltext` совпадение только по словам получает 0,25. При равной оценке первыми идут более ранние записи, затем сортировка по ID. Лимит применяется после фильтра и повторной проверки актуальности версий. При отзыве права чтения запрос отклоняется с `ACCESS_DENIED`.

Для `vector` и `hybrid` укажите модель в `[runtime]` и объявите её в `[[model]]`. Пример дополняет конфигурацию проекта с `[runtime.database]` и `[[memory]]`.

```toml
[runtime]
embedding_model = "encoder"

[[model]]
id = "encoder"
engine = "openai-embeddings"
base_url = "http://127.0.0.1:8001/v1/"
model = "embedding-model"
```

```js
const results = await Memory.get("notes").entries.find({
    query: "где забрать заказ",
    key: "address",
    mode: "hybrid",
    limit: 3
});
```

**Что получает модель.** При первом поиске Spore отправляет на `/embeddings` запрос и содержимое актуальных записей выбранной области с указанным `key`. Без `key` отбор охватывает всю область. Для JSON используется строковое представление SurrealDB. Пустой текст пропускается. При повторном поиске отправляются запрос и только те версии, для которых ещё нет совместимого вектора. Пустая область и `limit: 0` обходятся без вызова модели.

`filter`, `threshold` и положительный `limit` влияют на выдачу после вычисления векторов. Они не ограничивают передачу данных. В строгом режиме нужны `read` на память и `run` на модель. Отзыв доступа отклоняет Promise с `ACCESS_DENIED`.

Без `runtime.embedding_model` режимы `vector` и `hybrid` возвращают ошибку `MEMORY_SEARCH_UNAVAILABLE`. Код `MODEL_EMBEDDING_DIMENSION_MISMATCH` означает несовместимую размерность. Неизвестный режим и неверные параметры дают `TypeError`.

### Связи записей памяти

Коллекция `relations` доступна у `Memory.get(id)`, именованной области и `task.memory.get(id)`. Направленная связь соединяет две записи одной области. Следующий пример сохраняет историю переезда.

```js
const { entries, relations } = task.memory.get("notes");
const city = name => entries.create(
    MemoryEntry.builder().setKey("home.city").setContent(name).build()
);
const previous = await city("Москва");
const current = await city("Казань");
const link = await current.relate(previous, { type: "supersedes" });

const outgoing = relations.find({ filter: r => r.from === current.id });
const replaced = await entries.find({
    relatedTo: current.id, relation: "supersedes", direction: "out"
});
console.log(replaced[0].content); // Москва
await relations.get(link.id).delete();
```

- `await relations.create({ from, to, type })` принимает ID записей. `await entry.relate(other, { type })` принимает объект `MemoryEntry`. Оба варианта возвращают связь с полями `id`, `from`, `to`, `type`, `createdAt` и `source`. Связь сохраняется при обновлении версий записей. Тип задаётся непустой строкой.
- `relations.get(id)` и `relations.find({ filter })` синхронные. Фильтр необязателен. Удалённая или недоступная в этой области связь даёт `ReferenceError` при чтении по ID. Для связи, созданной через задачу, `source` содержит `agentId`, `contextId` и `taskId` с [проверкой доступа к источнику](#источник-записи-и-вложения). В остальных случаях `source` равен `undefined`.
- `await entries.find({ relatedTo, relation, direction, key, filter, limit })` возвращает актуальные версии непосредственных соседей без повторов, в порядке создания записей, затем по ID. Обязателен только `relatedTo` с ID записи. `direction` принимает `"out"`, `"in"` или `"both"` (по умолчанию). `relation` задаёт точный тип связи. Параметры `query`, `mode` и `threshold` несовместимы с `relatedTo`. Модель не вызывается.
- `await link.delete()` удаляет только связь. Чтение требует `read`, создание — `read` и `write`, удаление дополнительно требует `delete`. В задаче для изменения графа нужно подключение `read-write`.
- Попытка замкнуть цикл `supersedes` отклоняется с `MEMORY_RELATION_CYCLE`. Для `contradicts` сохраняются оба утверждения. Отсутствие одного из ID при создании или повторное удаление даёт `MEMORY_RELATION_NOT_FOUND`. Передача в `relate()` объекта другой области даёт `TypeError`.

### Версии записей памяти

`entries.get(id)` и `entries.find()` возвращают актуальные версии. Каждый `MemoryEntry` привязан к паре `id` и `version`. При чтении поля runtime запрашивает эту версию в БД с проверкой прав. После правки старый объект по-прежнему открывает предыдущую версию.

```js
const entries = Memory.get("notes").entries;
const initial = await entries.create(MemoryEntry.builder().setContent({ close: 18 }).build());
const corrected = await initial.update({ close: 19 });
const [original] = corrected.versions.find({ filter: v => v.version === 1 });
const restored = await original.restore();
console.log(restored.id === initial.id, restored.version, restored.content.close); // true 3 18
```

- `await entry.update(content)` заменяет содержимое целиком. Принимает текст или JSON, включая `null`. Остальные поля знания, источник и ссылки на артефакты сохраняются.
- `entry.versions.find()` синхронно возвращает историю по возрастанию номера. Для чтения требуется `read`. Можно передать синхронный `filter`.
- `await version.restore()` публикует копию выбранной версии под следующим номером. История сохраняется. `createdAt` указывает время создания записи, `updatedAt` — время публикации конкретной версии.

Оба изменения требуют `write` и возвращают новый `MemoryEntry`. Править через `update()` можно только текущую версию. При восстановлении runtime сверяет номер текущей версии с тем, который был актуален при получении истории. Если другая операция успела изменить запись, возникает `MEMORY_VERSION_CONFLICT`. Повторно получите запись или историю и сверьте изменения перед повторной записью.

`await entry.pin()` закрепляет всю запись, `await entry.unpin()` снимает закрепление. Оба метода требуют текущую версию и права `read` и `write`, в задаче также подключение `read-write`. Повторный вызов безопасен. Поле `entry.pinned` отражает текущее состояние для всех версий. Номер версии от закрепления не меняется.

`await entry.delete()` безвозвратно удаляет запись со всеми версиями, эмбеддингами и связями. Соседние записи и содержимое артефактов сохраняются. Нужны права `read`, `write` и `delete`, а в задаче также подключение `read-write`. Возвращается `undefined`. Устаревшая версия даёт `MEMORY_VERSION_CONFLICT`, закреплённая запись — `MEMORY_ENTRY_PINNED`. При повторном удалении или обновлении удалённой записи возникает `MEMORY_ENTRY_NOT_FOUND`.

### Источник записи и вложения

В следующем примере у задачи есть подключение `notes` с режимом `read-write`, публичное сообщение и [артефакт](#создание-и-версии-артефактов) на именованном томе.

```js
const [message] = task.messages.find();
const report = task.artifacts.get("report");
const saved = await task.memory.get("notes").entries.create(
    MemoryEntry.builder()
        .setContent("Отчёт проверен")
        .setMessageId(message.id)
        .setArtifacts([report])
        .build()
);
console.log(saved.source.messageId, saved.artifacts[0].version);
```

`saved.source` содержит `agentId` исполнителя (до назначения — владельца), `contextId` и `taskId`. Необязательный `setMessageId(id)` добавляет `messageId`. Принимается ID публичного сообщения этой задачи. Для записи через `Memory.get(id)` источник равен `undefined`, а передача `messageId` запрещена.

`setArtifacts(array)` принимает объекты `Artifact`. Сохраняются ссылки на конкретные версии в порядке передачи. Публикация новой версии не меняет `saved.artifacts`. Массив только для чтения, без вложений он пуст. Пока версия связана с записью памяти, её нельзя удалить. Артефакты на временном томе процесса привязать нельзя.

Доступ к содержимому записи не открывает исходную задачу или файлы. Для чтения источника и непустого списка вложений нужна capability `agent`. При каждом обращении к этим полям runtime проверяет права на соответствующие объекты. Если сообщение скрыто или задача удалена, `saved.source` выдаёт `ACCESS_DENIED`. Остальные поля остаются доступны по собственным правилам.

### Квоты и очистка памяти

Лимиты действуют на все области одного `[[memory]]` вместе. Значения по умолчанию можно переопределить в конфигурации.

```toml
[[memory]]
id = "notes"
[memory.limits]
max_entries = 100000
max_entry_size = "64KiB"
max_storage_size = "1GiB"
```

| Лимит | Что учитывается | Код ошибки |
|---|---|---|
| `max_entries` | Число записей, включая закреплённые | `MEMORY_ENTRY_LIMIT` |
| `max_entry_size` | Размер одной версии с метаданными, источником и ссылками на артефакты | `MEMORY_ENTRY_TOO_LARGE` |
| `max_storage_size` | Суммарный размер всех версий, включая историю | `MEMORY_STORAGE_LIMIT` |

Размер измеряется в байтах UTF-8 [JSON-представления данных версии](ai/memory.md#забывание-и-удаление). Обновление и восстановление добавляют новую версию. Снимок наследует лимиты и расходует собственную квоту.

Истёкшие и заменённые через `supersedes` знания сразу исключаются из автоматического подбора. Для ручного чтения остаются как минимум сутки с момента устаревания и последнего изменения. Закреплённые записи остаются до снятия защиты. Чтобы прежние факты не вернулись в подбор, запись с исходящей связью `supersedes` сохраняется, пока эта связь существует.

Spore проверяет настроенные ресурсы при запуске и затем раз в час. При нехватке места запись может сразу вытеснить устаревшие знания из той же области. При отказе по квоте все прежние записи остаются на месте.

### Удаление пользовательской памяти

```js
await Memory.get("notes").forgetUser("alice");
```

Передайте точный ID из `[[principal]]` без префикса `principal:`. Метод доступен на настроенном ресурсе. При `strict` и `permissive` нужны явные права `manage` и `delete` на `memory:notes`. В режиме `disabled` проверки прав отключены. Вызывайте метод из доверенного административного кода.

Операция безвозвратно удаляет область `user` этого пользователя в `notes`, включая закреплённые знания, все версии, связи, векторы и отслеживаемые копии в снимках. Ссылки на артефакты снимаются. Сами файлы, история задач, общие и именованные области и самостоятельно созданные записи в снимках сохраняются. Ограничения для старых снимков описаны в [MEMORY](ai/memory.md#удаление-пользовательской-памяти).

После удаления старые задачи теряют доступ к этому подключению. Незавершённое извлечение больше не может записать ответ. Новая задача может заново создать пользовательскую область. При успехе Promise возвращает `undefined`, в том числе при отсутствии данных. Повторный вызов удаляет и новые знания, если они успели появиться.

### Инструменты чтения памяти

При наличии `[[agent.memory]]` runtime добавляет три встроенных инструмента в конец списка `agent.tools`. Явно указанные имена сохраняют свои позиции. Если поле `tools` пропущено, доступны все три. Явный `tools = []` отключает их вместе с остальными инструментами модели. Подбор через `recall` работает независимо. Для модели без поддержки вызова инструментов укажите `tools = []`. В отдельной задаче набор инструментов можно сузить через `Task.builder().setTools(ids)`. Независимая копия через `Agent.builder().from(source).build()` не наследует подключения и инструменты памяти.

| Инструмент | Аргументы | Результат |
|---|---|---|
| `memory_list` | `memory`, необязательные `key`, `offset`, `limit` | Страница текущих записей с `id`, `version`, `createdAt` и ключом при его наличии. |
| `memory_search` | `memory`, `query`, необязательные `mode`, `key`, `threshold`, `offset`, `limit` | Страница пар `id` и `version` в порядке [поиска](#поиск-по-памяти). |
| `memory_get` | `memory`, `id`, необязательный `version` | Текущая версия, содержимое, тип, теги и при наличии ключ и срок действия. |

`memory` — ID подключения. В схеме модели перечислены только разрешённые для задачи ID. Выбор `scope` и пользователя остаётся за runtime. При отсутствии доступных подключений эти функции в запрос не попадают. В `strict` агенту и инициатору нужны права `view` и `call` на каждый инструмент и `read` на память. Для `vector` и `hybrid` нужно также право `run` на модель эмбеддингов.

Список и поиск возвращают `{items, nextOffset}`. По умолчанию `offset = 0` и `limit = 20`. Допустимый `limit` от 1 до 100. Размер страницы дополнительно ограничен бюджетом результата инструмента. Для продолжения передайте `nextOffset` как `offset`. Значение `null` означает конец выборки.

Например, модель вызывает `memory_search` с такими аргументами.

```json
{"memory":"notes","query":"склад","mode":"fulltext","limit":5}
```

Для чтения передайте в `memory_get` ID и версию из найденной пары.

```json
{"memory":"notes","id":"c02a71c2-b172-4237-81dd-64dd5f19dc6b","version":2}
```

Если версия успела измениться, вызов возвращает `MEMORY_VERSION_CONFLICT`. Для отсутствующей записи возвращается `MEMORY_ENTRY_NOT_FOUND`. Без модели эмбеддингов запросы `vector` и `hybrid` возвращают `MEMORY_SEARCH_UNAVAILABLE`.

Вызовы [чувствительные](#чувствительные-вызовы). Аргументы и результат скрыты в событиях и журнале вызовов. Модель получает ответ, а её собственный текст может содержать эти данные. После перезапуска runtime [не воспроизводит](ai/memory.md#восстановление-начатой-задачи) шаг, которому нужны скрытые данные. Для работы из JS используйте `task.memory.get(id).entries`. Через `Tool.get()` эти функции недоступны.

### Инструменты записи в память

Перечислите нужные функции в `tools`. При наличии `[[agent.memory]]` разрешите запись хотя бы для одного подключения. Без таких секций инструменты работают с [объектом, явно переданным задаче](#временная-память-задачи). В примере модель может изменять общий ресурс `notes`, а удаление требует подтверждения. Модель `chat` и ресурс `notes` должны быть объявлены в проекте.

```toml
[[agent]]
id = "editor"
model = "chat"
instruction = "Сохраняй согласованные решения проекта."
tools = ["memory_save", "memory_update", "memory_relate", "memory_delete"]

[agent.approval]
destructive = true

[[agent.memory]]
id = "notes"
scope = "shared"
access = "read-write"
```

| Инструмент | Аргументы | Результат |
|---|---|---|
| `memory_save` | `memory`, `content`, необязательные `key`, `kind`, `tags`, `metadata`, `importance`, `expiresAt` в миллисекундах Unix | `{id, version}` новой записи, даже если ключ уже встречался |
| `memory_update` | `memory`, `id`, `version`, `content` | `{id, version}` новой версии с полной заменой содержимого и сохранением источника и остальных полей |
| `memory_relate` | `memory`, `from`, `to`, `type` | `{id}` новой [направленной связи](#связи-записей-памяти) между записями одной области |
| `memory_delete` | `memory`, `id`, `version` | `{deleted: true}` после [удаления всей записи](#версии-записей-памяти) |

Для изменения и удаления возьмите пару `id` и `version` из [результата чтения](#инструменты-чтения-памяти). При конфликте версий перечитайте запись перед принятием решения. Модель может передать в `content` любое значение JSON. Область и источник новой записи определяет runtime по задаче. Передача источника и вложений через `memory_save` запрещена.

В режиме `strict` агенту и инициатору нужны `view` и `call` на инструмент, `read` и `write` на память, для удаления также `delete`. Схема каждой функции перечисляет только подходящие подключения. В `[agent.permissions]` настройка `read_only = true` исключает все четыре функции, `allow_destructive = false` исключает удаление. Субагент через `fork()` не наследует инструменты записи. В задаче `Task.builder().setTools(ids)` может сузить список.

Все четыре вызова [чувствительные](#чувствительные-вызовы). Аргументы и результаты скрыты в событиях и журнале вызовов. Подтверждение определяется правилами агента, в том числе `sensitive` для всех четырёх функций и `destructive` для удаления. В JS используйте `entries.create()`, `entry.update()`, `entry.relate()` и `entry.delete()`. Прямые операции JS проверяют права на память и обходятся без диалога подтверждения инструментов.

## Agent

Возможность JS `agent` открывает синхронный доступ к [описаниям агентов](ai/agent.md#описания-агентов) из `[[agent]]`. Чтение описания не запускает задачу и не обращается к модели.

```js
const agent = Agent.get("stock_assistant");
const available = agent.find({filter: a => a.tools.includes("check_stock")});
console.log(agent.id, agent.model, available.length);
```

- `Agent.get(id)` принимает строку. Неизвестный и скрытый ID дают `ReferenceError`. В режиме `strict` нужно право `view` на агента. Право `run` само по себе не раскрывает инструкцию.
- `agent.find()` возвращает массив всех видимых описаний, включая самого агента. Скрытые записи не передаются в `filter`. Предикат должен вернуть boolean.
- Свойства `id`, `description`, `model`, `instruction` и `tools` доступны для чтения. `model` содержит ID модели. `tools` содержит ID разрешённых инструментов в порядке объявления с автоматически добавленными [инструментами чтения памяти](#инструменты-чтения-памяти). В режиме `strict` у агента и инициатора должны быть оба права на инструмент, `view` и `call`.
- Список `agent.tools` не выдаёт прав на прямой вызов через `Tool.get`. Для него по-прежнему действует список `[[instance]].tools`. [Приём задачи через `agent.run(task)`](#управление-задачей) ставит её в очередь или фиксирует отказ.

### Время жизни агента

Если в проекте объявлен хотя бы один `[[agent]]`, runtime работает до сигнала остановки даже без инстансов, активных задач и HTTP-сервера. Для завершения такого проекта отправьте сигнал остановки. Вызов `Agent.get(id)` из разных инстансов обращается к одному агенту. У каждого агента своя [очередь задач](#очередь-агента).

Инстанс может [создать собственного агента](../examples/project/agent/README.md) без `[[agent]]`. Достаточно выбрать модель. По умолчанию системной инструкции и инструментов нет.

```js
const agent = Agent.builder().setModel("assistant").build();
const task = agent.tasks.create(Task.builder().setMessage("Привет!").build());
agent.run(task);
await task.wait();
await agent.dispose();
console.log(task.status, task.result?.message.content);
```

Управление таким агентом и его задачами доступно создавшему его инстансу. В режиме `strict` требуется `run` на модель. Для локальных инструментов в `setTools()` нужны список `[[instance]].tools` и права `view` и `call`. Для `request_input` и встроенных [инструментов артефактов](#инструменты-управления-артефактами) тоже нужны эти права. Их можно указать в `setTools()` агента без включения в список локальных обработчиков. При выходе инстанса runtime освобождает агента и потомков, включая отмену отделённых задач. В проекте без персистентных агентов и других активных сервисов дождитесь результата до выхода инстанса.

Лимит одновременно живущих временных агентов задаётся на весь runtime. Значение по умолчанию равно 32, ноль отключает их создание.

```toml
[runtime]
max_temporary_agents = 32
```

```js
const stock = Agent.get("stock_assistant");
const copy = Agent.builder().from(stock)
    .setId("reviewer")
    .setInstruction("Проверь отчёт.")
    .setTools(["check_stock"])
    .build();
const child = stock.fork(copy);
console.log(child.parent.id, copy.parent); // stock_assistant undefined
await copy.dispose();
await child.dispose();
```

- `agent.fork()` создаёт субагента с новым ID. Его время жизни ограничено родителем. `parent.children.find({filter})` и `parent.children.get(id)` показывают непосредственных потомков текущего инициатора после [проверки создания](#хуки-создания-субагента).
- `parent.fork(source)` получает инструкцию и модель из доступного объекта `Agent`. Остаются только инструменты, доступные у обоих агентов, в порядке из `source`. Родитель задаёт полномочия, лимиты и настройки контекста. После создания помощника можно освободить образец.
- `Agent.builder().from(source).build()` создаёт самостоятельную копию. При выходе инстанса runtime освобождает копию вместе с её потомками.
- `setId(id)` задаёт ID самостоятельного агента. Пустые имена, `*` и префикс `temporary-` запрещены. ID занят до остановки runtime, в том числе после `dispose()`. Повторное использование выдаёт `AGENT_ID_IN_USE`. Для повторяемых запусков оставьте выбор ID реестру.
- При наличии [системной БД](ai/memory.md#хранение-в-surrealdb) `build()` и `fork()` возвращают объект после записи версии агента. Реестр генерирует ID с UUID. Чтобы открыть прежние контексты после перезапуска, соберите агента с тем же `setId()` от того же устойчивого инициатора. Чужой ID или ID агента из конфигурации занять нельзя.
- В этом режиме `await agent.dispose()` дожидается записи `disposed_at`. При отказе БД агент остаётся в реестре. После освобождения его версии и контексты сохраняются.
- Для копии доступны `setInstruction(text)`, `setModel(id)` и `setTools(ids)`. Аналогичные параметры помощника передаются в `parent.fork({instruction, model, tools})`. Список инструментов можно только сузить, `[]` отключает все. Для смены модели нужны права `run` у инициатора и агента. Runtime проверяет окно контекста и совместимость модели с выбранными инструментами.
- Временные агенты не появляются в `Agent.get()` и `agent.find()`. Диалоги, задачи и очереди у них отдельные.
- Для `from(source)` и `fork()` от конфигурационного агента в режиме `strict` на исходном агенте нужны права `view` и `fork` для создания и `manage` для освобождения. Права на задачи проверяются по тому же исходному агенту. Анонимный вызов не может создавать временных агентов.
- `await agent.dispose()` освобождает место один раз. Если есть живые потомки или незавершённые задачи, включая `created`, метод отклоняется с `AGENT_BUSY`. После освобождения нельзя принимать задачи или создавать потомков. Ранее полученные ссылки на завершённые задачи сохраняют доступ к их результатам и событиям.
- При выходе инстанса runtime освобождает его помощников у персистентного родителя. Если у помощника осталась принятая задача с `detached: true`, он и его предки сохраняются до её завершения. Незапущенная задача в статусе `created` отменяется. Таймаут простоя пока отсутствует.

### Восстановление агента из билдера

При наличии `[runtime.database]` повторите сборку в той же группе инстансов с `max = 1`, прежним ID, источником полномочий и настройками. Вызов `build()` возвращает [поддерживаемые незавершённые задачи и нужных им субагентов](ai/memory.md#восстановление-временных-агентов) из системной БД. Укажите `setId()` уже при первой сборке. Без него каждый запуск создаёт независимого агента.

```js
const helper = Agent.builder()
    .setId("helper")
    .setModel("assistant")
    .setTools(["request_input"])
    .build();
const pending = helper.tasks.find({filter: t => t.status === "inputRequired"});
```

Субагенты корня из `[[agent]]` восстанавливаются при старте runtime. Найти исполнителя можно через `parent.children.get(task.executorId)`. Повторный `fork()` создаёт нового субагента. При изменении прав, несовместимой версии или нехватке мест в `max_temporary_agents` затронутое дерево задач остаётся в архиве.

**Восстановление через отдельный журнал.** Задайте `setRecoveryVolume("journal")` или `setRecoveryDatabase("history")`. Действует последний вызов. При каждом старте инстанса собирайте агента с тем же ID и журналом. Для этого режима действуют следующие условия.

```js
const helper = Agent.builder()
    .setId("helper")
    .setModel("assistant")
    .setRecoveryVolume("journal")
    .build();

const pending = helper.tasks.find({filter: t => t.status === "inputRequired"});
```

- Нужны группа инстансов с `max = 1` и возможность JS `agent`. Без явного `setId()` вызов `build()` выдаёт `TypeError`, при `max > 1` — `RECOVERY_INITIATOR_UNSUPPORTED`.
- Для тома нужны возможность JS `volume` и права `list`, `read`, `write`. Для [SurrealDB](#журнал-в-surrealdb) нужны возможность `database` и права `read`, `write`, `manage` на базу. При отсутствии возможности или прав `build()` выдаёт `AccessDeniedError`.
- Журнал выбирается по ID группы, ID агента и источнику полномочий. Сборка через `.from(Agent.get("stock_assistant"))` и сборка без `.from()` используют разные журналы, даже если модель и ID совпадают. Давайте прямой доступ к тому или базе только доверенным модулям. Эти права позволяют читать и изменять записи других агентов в том же хранилище.
- Вызов `build()` синхронно возвращает в реестр задачи и нужных им субагентов. До этого момента они не исполняются. Действуют [общие условия продолжения](#журнал-незавершённых-вызовов) и текущие права. Для доступа используйте возвращённый объект. В `Agent.get()` он не появится.
- Для агента с автоматическим обработчиком вопросов `build()` выдаёт `RECOVERY_UNSUPPORTED`. Том только для чтения вызывает `RECOVERY_WRITE_FAILED`. При повреждении журнала вызов завершается с `RECOVERY_FAILED`. После исправления записей можно повторить сборку с тем же ID.
- Остановка runtime сохраняет контрольные точки. Если инстанс завершился сам, его самостоятельные агенты освобождаются, а незавершённые задачи отменяются даже при `detached: true`. Успешная сборка резервирует ID до остановки runtime, в том числе после `dispose()`.

### Хуки жизненного цикла агента

Укажите обработчики в `[agent.hooks]`. Эти четыре привязки относятся к самому агенту. В `[agent.task_hooks]` они вызывают ошибку конфигурации.

```toml
[agent.hooks]
before_start   = [{ module = "policy", handler = "checkAgent" }]
after_ready    = [{ module = "policy", handler = "report", capabilities = ["console"] }]
before_dispose = [{ module = "policy", handler = "report", capabilities = ["console"] }]
after_dispose  = [{ module = "policy", handler = "report", capabilities = ["console"] }]
```

```js
// policy.js
export function checkAgent(event) {
    if (event.agent.temporary && event.model.id !== "assistant") {
        return event.deny("Для временного агента нужна модель assistant");
    }
    return event.allow();
}

export function report(event) {
    console.log(event.agent.id, event.name, event.reason);
}
```

- **Запуск.** Проверки `beforeStart` выполняются последовательно один раз на агента. `allow()` или `undefined` разрешают запуск. При `deny(reason)`, исключении, таймауте или неверном решении оставшиеся проверки и `afterReady` пропускаются.
- **Агент из конфигурации.** Runtime проверяет экспорты при подготовке проекта. При запуске он вызывает `beforeStart` до старта инстансов. Отказ прерывает запуск проекта с `AGENT_START_DENIED` и ID агента. Обработчики используют права агента.
- **Временный агент.** `agent.fork()` наследует привязки родителя, `Agent.builder().from(source).build()` наследует привязки образца. Оба метода синхронно возвращают объект. Пока планировщик выполняет общую проверку запуска, принятые задачи остаются в очереди. При отказе они и последующие задачи получают `rejected` с кодом `AGENT_START_DENIED` до `beforeRun`. После отказа агент занимает место до освобождения. Права обработчиков ограничены пересечением прав создателя и агента.
- **Готовность.** После успешных проверок runtime вызывает `afterReady`. По умолчанию задачи ждут завершения наблюдателей. С `background = true` достаточно постановки в очередь. Ошибка наблюдателя сохраняет допуск.
- **Освобождение.** Runtime ставит `beforeDispose` и `afterDispose` в [очередь уведомлений](#наблюдение-за-результатом-инструмента) по обе стороны освобождения ресурсов. Оба обработчика получают снимки без методов принятия решений. `dispose()` не ждёт их исполнения. Повторный вызов и отказ с `AGENT_BUSY` не создают уведомлений. При сигнале остановки runtime ждёт завершения очереди до пяти секунд. Переполнение очереди или принудительная остановка могут привести к потере уведомлений.

Неизменяемый снимок содержит `id`, `name`, `phase`, `timestamp`, `executionId`, `subject`, `metadata`, `agent.id`, `agent.temporary`, `agent.parentId` (`null` для самостоятельного агента) и `model.id`. При освобождении добавляются `ready` и `reason`. Значения `dispose`, `instanceExit` и `shutdown` обозначают явное освобождение, выход инстанса и остановку runtime соответственно.

[Запуск](../crates/agent/src/registry/startup.rs) · [Освобождение](../crates/agent/src/registry/lifecycle.rs) · [Интеграционные тесты](../crates/server/tests/tasks.rs)

### Хуки создания субагента

Для `parent.fork()`, `parent.fork(overrides)` и `parent.fork(source)` действуют обработчики родителя из `[agent.hooks]`. В `[agent.task_hooks]` такие привязки запрещены. Самостоятельная копия через `Agent.builder().from(source).build()` пропускает эту проверку и наследует обработчики для будущих вызовов `fork()`.

```toml
[agent.hooks]
before_fork = [{ module = "policy", handler = "checkFork" }]
after_fork  = [{ module = "policy", handler = "reportFork", capabilities = ["console"] }]
```

```js
// policy.js
export function checkFork(event) {
    if (event.toolCount > 2) {
        return event.deny("Субагенту разрешено не более двух инструментов");
    }
    return event.allow();
}

export function reportFork(event) {
    console.log(event.agent.id, event.child.id, event.outcome);
}
```

1. Runtime синхронно проверяет права, параметры и лимит временных агентов. При ошибке `fork()` выбрасывает исключение до вызова хуков. При успехе он резервирует место и возвращает объект с уникальным ID.
2. Если настроены хуки создания, планировщик последовательно выполняет проверки `beforeFork`. Пока решение не принято, можно создать и поставить задачи в очередь. Субагент скрыт из `parent.children`. Попытка использовать его как родителя или образец завершается с `AGENT_NOT_READY`.
3. При `allow()` или `undefined` от всех проверок субагент появляется в `children`. Сначала вызывается `afterFork` с `outcome = "success"` и `result.id`, затем [beforeStart и afterReady](#хуки-жизненного-цикла-агента) субагента. Только после этого могут стартовать его задачи. Ошибка наблюдателя сохраняет решение. С `background = true` запуск продолжается после постановки уведомления в очередь.
4. При `deny(reason)`, исключении, таймауте или неверном решении runtime освобождает место и отклоняет все незавершённые задачи субагента с `FORK_ACCESS_DENIED`. У ссылок на задачи остаётся история. Новые операции с субагентом возвращают `AGENT_DISPOSED`. Наблюдатель получает `outcome = "denied"` и `error.code` без текста причины.
5. Если вызвать `dispose()` во время проверки при отсутствии незавершённых задач, наблюдатель получит через очередь `outcome = "canceled"` и `FORK_CANCELLED`. При отказе и отмене проверки хуки запуска и освобождения субагента пропускаются.

Оба обработчика получают неизменяемый снимок. В нём `agent.id` обозначает родителя, `child.id` — новый ID, `model.id` и `toolCount` — модель и число выбранных инструментов субагента. Поле `executionId` связывает обе фазы. Инструкции и содержимое задач в снимок не входят. Права ограничены пересечением прав инициатора и родителя.

### Context и Task

Оба класса доступны с возможностью JS `agent`. Все операции регистрации и поиска синхронные. Для примера нужен локальный агент `stock_assistant`. В режиме `strict` выдайте вызывающему инстансу права `view` и `run` на него.

```js
const agent = Agent.get("stock_assistant");
const context = agent.contexts.create(Context.builder().build());
const request = Task.builder()
    .setMessage("Проверь остаток A-17.")
    .setMetadata({orderId: "42"})
    .setPriority(1)
    .build();

const task = context.tasks.create(request);
const child = task.subtasks.create(
    Task.builder().setMessage("Уточни наличие на складе.").setTools([]).build()
);

const same = agent.tasks.get(child.id);
console.log(same.status, same.parent.id === task.id); // created true
const selected = context.tasks.find({filter: t => t.metadata.orderId === "42"});
```

`build()` фиксирует параметры без ID. Один набор можно передавать в `create()` несколько раз. Каждая регистрация даёт новый ID. Задача получает статус `created`, поля `ownerId`, `contextId`, `createdAt` (миллисекунды Unix), `priority`, `detached` и копию `metadata`. У подзадачи дополнительно есть `parentId` и ссылка `parent`. При создании отсутствуют `executorId`, `startedAt` и `finishedAt`.

| Коллекция | Что регистрирует `create(request)` |
|---|---|
| `agent.contexts` | Диалог из параметров `Context.builder()`. |
| `agent.tasks` | Задачу в новом диалоге. Поиск охватывает все доступные задачи владельца, включая подзадачи. |
| `context.tasks` | Задачу в указанном диалоге. |
| `task.subtasks` | Непосредственную подзадачу в отдельном диалоге того же агента. |

У всех коллекций есть `get(id)` и `find({filter} = {})`. Поиск возвращает снимок списка в порядке регистрации. Созданные внутри фильтра записи попадут в следующий поиск. Предикат должен вернуть boolean. Неизвестный, скрытый или относящийся к другой коллекции ID даёт `ReferenceError`.

Если настроена [системная БД](ai/memory.md#хранение-в-surrealdb), runtime сохраняет явный контекст агента из `[[agent]]` или временного агента при `agent.contexts.create()`. Пустой контекст уже доступен через `get()` и `find()` после перезапуска той же группы с `max = 1`. При каждом таком вызове runtime читает БД и проверяет владельца и инициатора. Это относится также к хукам, инструментам модулей и HTTP-обработчикам с возможностью `agent`. Один и тот же `principal` может открыть свой контекст в следующем HTTP-запросе. Анонимные запросы работают с отдельными временными контекстами. У группы с несколькими инстансами без устойчивого инициатора доступ ограничен текущим запуском.

С `[runtime.database]` сохранённые поля задачи и `context.concurrency` читаются [при каждом обращении](ai/memory.md#чтение-и-отказы-бд). Хендл можно использовать повторно. Например, `task.status` до и после `await task.wait()` может вернуть разные значения. Чтобы получить снимок для нескольких вычислений, сохраните прочитанное значение в переменную. `task.metadata` возвращает отдельную копию. Изменения в ней не записываются в задачу.

`task.events.find()` и `task.messages.find()` учитывают уже доступные в текущем процессе события, ожидающие записи. Для сохранённых событий проверка видимости действует и в открытой подписке. Если после получения хендла запись задачи стала недоступной в БД, чтение её сохранённого поля выдаёт `TASK_NOT_FOUND`. Отзыв права `view` даёт `ACCESS_DENIED`.

При регистрации задачи или подзадачи из JS runtime записывает задачу, неявный контекст и первые события `status` и `message` одной транзакцией. Существующий контекст используется повторно. Вызов `create()` остаётся синхронным. При отказе БД он выдаёт `DATABASE_WRITE_FAILED`.

Если ответ БД потерян, runtime [сверяет запись](ai/memory.md#границы-транзакций) по уникальному ID операции и состоянию всех затронутых задач. При совпадении выполнение продолжается. Если сверка не подтвердила запись, возникает `DATABASE_OUTCOME_UNKNOWN`. В этом случае транзакция могла пройти. Runtime не повторяет запись автоматически.

Для таких задач `agent.run(task)` и `task.delegate(target)` дожидаются записи исполнителя, его версии и события `submitted`. Оба метода возвращают тот же объект задачи без `await`. До подтверждения БД очередь резервирует место, а вызов модели ещё не начинается. При отказе БД резерв освобождается. Коды ошибок те же, что у `create()`. При `DATABASE_OUTCOME_UNKNOWN` в БД уже может быть запись о подаче, хотя runtime не запустил задачу.

Перед первым вызовом модели runtime сохраняет переход в `working`, время старта и накопившиеся в очереди события одной транзакцией. Пока идёт запись, задача остаётся в `submitted` и занимает одно место исполнения. Это место уже вычтено из `agent.stats.available`. Если подтвердить старт не удалось или за время записи отозвано право `run`, модель не вызывается. Если задача не отменена, проверьте `task.status` и `task.error.code` после `await task.wait()`.

При паузе, возобновлении, запросе ввода или подтверждения новый статус и события становятся видны после подтверждения БД. Это относится и к ответам через `task.send()`, `approve()` и `reject()`. Повторный запуск сохраняет исходное значение `task.startedAt`. Если время на ответ истекло, задача получает статус `expired` и ошибку `TASK_EXPIRED`. При истечении срока подтверждения инструмента появляется событие `approvalExpired`, и задача возвращается в очередь. Ответ на пересланный вопрос локальной подзадачи и смена состояния корня записываются вместе. До первого запуска корень после последнего ответа возвращается в `created`. Вопрос удалённого агента по A2A и его пересылка корню также становятся видны после подтверждения БД.

Вызов `await task.cancel()` останавливает локальное выполнение и дожидается записи отмены задачи и её активных локальных подзадач. У отменённой задачи доступны `status === "canceled"` и `finishedAt`. Ранее завершённые задачи сохраняют результат. Если БД отклоняет запись у одного из потомков, транзакция откатывается для всей ветви. Вызов завершается ошибкой `DATABASE_WRITE_FAILED`, а остановленные задачи в текущем процессе получают статус `failed`. Удалённые агенты подтверждают отмену отдельно.

При отказе в запуске сохраняются `status === "rejected"`, `error` и `finishedAt`. Например, при `CONTEXT_BUSY` исполнитель ещё не назначен. При отказе хука запуска после подачи `executorId` сохраняется.

При завершении агентского цикла с ответом или ошибкой runtime записывает итоговые события, время завершения и расход задачи и её предков одной транзакцией. Для успешного ответа БД выделяет следующий номер завершения в диалоге. Результат становится виден в JS после подтверждения БД. При отказе записи задача в текущем процессе получает `DATABASE_WRITE_FAILED`. При потере подтверждения возможна ошибка `DATABASE_OUTCOME_UNKNOWN`, даже если результат сохранился.

После перезапуска тот же инициатор с правом `view` может читать задачи через `agent.tasks`, `context.tasks`, `task.parent` и `task.subtasks` без `await`. Делегированная задача остаётся в коллекции владельца. БД ограничивает выборку до вызова вашего фильтра. При совпадении времени создания до миллисекунды задачи из БД сортируются по ID.

Если в runtime нет активной или восстановленной задачи, сохранённая запись доступна только для чтения. При подтверждённом завершении доступны `task.result` или `task.error`, `task.finishedAt`, `task.usage`, `task.events` и `task.messages`. Служебные события скрыты. Статус показывает последний сохранённый этап. При прерывании процесса или ошибке записи в БД может остаться предыдущий статус. Для чтения с заданного события используйте [`task.events.subscribe({after})`](#события-задачи). Попытка запуска, изменения или ожидания через `task.wait()` для такой записи даёт `TASK_NOT_FOUND`.

С `[runtime.database]` при перезапуске [восстанавливается очередь](ai/memory.md#восстановление-очереди-до-первого-старта) локальных агентов из конфигурации и их [субагентов](ai/memory.md#восстановление-временных-агентов). Задачи в `submitted` возвращаются к своему исполнителю. Для `paused` сохраняется пауза, снять её можно через `await task.resume()`. Повторно вызывать `run()` или `delegate()` не нужно. Нужны прямая подача от устойчивого инициатора, совместимые версии агентов и текущие права. При несовместимости запись остаётся в архиве. Для [восстановления входных артефактов](#входные-артефакты-задачи) укажите именованный том у источника.

В [дереве задач](ai/memory.md#восстановление-дерева-задач) напрямую созданный черновик `created` снова доступен для `run()` или `delegate()`. Если корень показывает вопрос потомка, ответьте через `root.send({message, callId})`. После последнего вопроса корень вернётся в прежнее состояние. Готовый ответ родителя появится в `result` после завершения делегированных потомков. Повторного обращения к модели для этого ответа нет. При несовместимости одной ветви всё дерево остаётся в архиве. Подписка на восстановленный черновик ждёт новых событий. У черновиков без сохранённого признака прямого создания доступна только архивная история.

Для [уже начатой задачи](ai/memory.md#восстановление-начатой-задачи) в `inputRequired` или `approvalRequired` сохраняются прежние `callId` и срок ответа. Используйте `task.send()` или методы подтверждения как до перезапуска. Если решение уже принято, повторять его не нужно. После перезапуска агент продолжит группу с первого необработанного вызова. Рабочие реплики и результаты инструментов остаются скрыты от `task.messages`.

Задача в `working` с неизвестным исходом вызова автоматически из системной БД не запускается. Для [локального обработчика ввода](ai/memory.md#восстановление-обработчика-ввода) сохраняются ID подзадачи, пауза и связь с конкретным вопросом. Если обработчик уже завершился, реестр передаёт готовое решение без повторного вызова модели. Ручной ответ отменяет ожидающего обработчика. Восстановление задач со скрытыми данными инструмента пока ограничено. Если дополнительно настроен [журнал восстановления](#журнал-незавершённых-вызовов), он записывается после транзакции. При ошибке журнала подтверждённые записи остаются в системной БД.

- `Context.builder().setConcurrency(mode)` задаёт `sequential`, `parallel` или `reject`. Без явного режима берётся `[agent.context].concurrency`, по умолчанию `sequential`. Режим определяет порядок допуска к исполнению в этом диалоге.
- `Task.builder().setMessage(value)` обязателен. Принимает строку или [массив частей сообщения](#мультимодальный-ввод). `setMetadata(object)` копирует JSON-объект. `setPriority(integer)` принимает 32-битное целое со знаком, по умолчанию 0. `setDetached(boolean)` по умолчанию выключен. При выходе инстанса его незавершённые задачи отменяются, кроме задач с `detached: true`. Остановка самого агента или runtime отменяет и отделённые задачи.
- `setArtifacts(versions)` задаёт [входные артефакты задачи](#входные-артефакты-задачи). Принимает массив объектов `Artifact`. Для [отправки по A2A](#отправка-версий-по-a2a) вторым аргументом передайте внешнего агента. Повторный вызов заменяет список и разрешение на отправку, `[]` очищает список.
- `setMemory(memory)` подключает [локальный черновик или частный снимок](#временная-память-задачи) на время задачи.
- `setTools(ids)` сужает набор инструментов. Пустой массив запрещает все. Подзадача наследует ограничения родителя. Попытка расширить доступ даёт `AccessDeniedError` до создания записи.
- `onBeforeRun({module, handler})` и `onAfterRun({module, handler})` выбирают [хуки запуска задачи](#хуки-запуска-задачи).
- `onPause({module, handler})`, `onResume({module, handler})` и `onCancel({module, handler})` выбирают [уведомления о смене статуса задачи](#уведомления-о-смене-статуса-задачи).
- `onBeforeStep({module, handler})` и `onAfterStep({module, handler})` выбирают [хуки шага агента](#хуки-шага-агента).
- `onBeforeModel({module, handler})` и `onAfterModel({module, handler})` выбирают [хуки запросов модели](#хуки-запросов-модели).
- `onBeforeTool({module, handler})` и `onAfterTool({module, handler})` добавляют [хуки инструментов задачи](#хуки-инструментов-задачи).
- По умолчанию диалоги и задачи хранятся в памяти runtime. Чтение ограничено агентом-владельцем и исходным инициатором. В анонимном HTTP-обработчике реестр изолирован на время JS-контекста. Удаление JS-ссылки не удаляет запись из реестра.

### Контекстное окно агента

В P0 настройки проверяются при загрузке проекта. При первом переходе в `working` нативный шаг фиксирует реплики успешно завершённых задач диалога в порядке завершения. При настроенной `[runtime.database]` в снимок входят и сообщения из предыдущих запусков Spore. При возобновлении снимок сохраняется. Делегированный исполнитель не получает историю исходного диалога. [Сборка запроса](ai/agent-prompt.md#реализация-p0) учитывает текущие права на инструменты и остаток бюджета.

```toml
[agent.context]
max_tokens = 32768
reserve_tokens = 4096
strategy = "truncate"
compact_threshold = 0.8
compact_target = 0.5
```

Если опустить `max_tokens`, агент берёт `max_context_tokens` модели или 8192, если оба значения отсутствуют. Увеличить известное окно модели нельзя. На ответ по умолчанию отводится 20% окна с округлением вверх. В примере вход занимает до 28 672 токенов. Пороги задаются долями этого бюджета, причём `0 < compact_target < compact_threshold <= 1`.

При достижении порога `truncate` (по умолчанию) убирает из запроса старые незакреплённые сообщения до цели, сохраняя группы вызовов с результатами целиком. Журнал задачи остаётся прежним. Стратегия `error` сохраняет весь запрос. Если вход превышает бюджет, задача завершается с `CONTEXT_OVERFLOW`.

До первой подготовки запроса `task.window` возвращает `undefined`. Затем доступен неизменяемый снимок с полями `capacity`, `reserved`, `used`, `remaining`, `estimated`. Режимы модели `auto` и `estimate` дают приближённую оценку, включая схемы инструментов и вложения. Для агентов пока поддерживаются только эти два режима.

### Очередь агента

Значения по умолчанию для одного `[[agent]]` приведены ниже. Если в конфигурации уже есть `[agent.limits]`, добавьте поля в неё. Обе числовые настройки принимают положительные целые числа в пределах `u32`. Сейчас поддерживается только политика `reject`. Настройки очереди нельзя менять через `Task.builder().setLimits()`.

```toml
[agent.context]
concurrency = "sequential"

[agent.limits]
max_concurrent_tasks = 8
max_queue_size = 100
queue_overflow = "reject"
```

| Режим диалога | Правило |
|---|---|
| `sequential` | Порядок задают вызовы `run()`. Пока предыдущая задача не завершена, в том числе при паузе или ожидании ответа, следующие реплики этого диалога ждут. |
| `parallel` | Задачи одного диалога могут занимать разные свободные места. |
| `reject` | При наличии принятой незавершённой задачи в том же диалоге новая получает `rejected` с кодом `CONTEXT_BUSY`. Задачи в `created` не мешают приёму. |

Очередь учитывает все задачи в `submitted`, включая ожидающие предыдущей реплики. При заполнении новая задача получает `rejected` с кодом `QUEUE_FULL`. Продолжение ранее принятой задачи через `task.resume()` или `task.send()` разрешено даже при полной очереди. Поэтому `queued` может временно превысить `max_queue_size`.

Среди готовых задач планировщик выбирает наибольший приоритет. За каждые 30 секунд в очереди начисляется один дополнительный балл без изменения `task.priority`. При равенстве первой идёт задача, которая раньше встала в очередь. Приостановленные задачи и задачи в ожидании ответа освобождают место исполнения. Уже начатую работу более приоритетная задача не прерывает.

`agent.stats` возвращает снимок счётчиков `running`, `queued`, `paused`, `waiting` и `available`. Для чтения в режиме `strict` нужно право `view`, для управления агентом — `manage`.

- `await agent.pause()` приостанавливает выдачу работы. Агент по-прежнему принимает задачи, `available` равен нулю.
- `await agent.resume()` разрешает выдачу работы. Состояние отдельных задач в `paused` сохраняется.
- `agent.drain()` сразу закрывает приём новых задач с кодом `AGENT_DRAINING` до конца жизни агента. Promise завершается после перехода всех принятых задач в конечный статус. Уже принятые задачи можно продолжать или отменять. Если принятая задача на паузе, для завершения `drain()` её нужно продолжить или отменить.

### Локальное делегирование

`task.delegate(target)` принимает объект `Agent` и синхронно возвращает ту же задачу. Передать можно задачу в состоянии `created`. При приёме изменяются `executorId` и статус. Поля `id`, `ownerId`, `contextId` и `parentId` сохраняются. Повторный запуск через `delegate()` или `run()` даёт `TASK_INVALID_STATE`.

```js
const owner = Agent.get("coordinator");
const accountant = Agent.get("accountant");
const request = Task.builder().setMessage("Проверь сумму заказа 42").build();
const task = owner.tasks.create(request);
task.delegate(accountant);
await task.wait();
console.log(task.ownerId, task.executorId, task.status);
```

В конфигурации владельца перечислите разрешённых самостоятельных исполнителей. Для примера выше добавьте к `[[agent]]` с ID `coordinator` следующие секции.

```toml
[[agent.agents]]
id = "accountant"

[[agent.access.agent]]
id = "accountant"
actions = ["delegate"]
```

В режиме `strict` инициатору нужны `view` и `run` на обоих агентов и `delegate` на владельца. Владельцу нужно право `delegate` на самостоятельного адресата. Для собственного непосредственного субагента достаточно связи с родителем и тем же создателем. Создание субагента требует `fork`. Независимую временную копию можно запустить через её собственный `run()`. Строковый адресат даёт `TypeError`, отказ в доступе оставляет задачу в `created`.

```js
const helper = owner.fork({ instruction: "Проверь арифметику." });
const root = owner.tasks.create(request);
const part = root.subtasks.create(request);
part.delegate(helper);
await part.wait();
console.log(part.parent.id, root.usage.tree);
```

В примере `root` не запускается автоматически, но может [принять вопрос помощника](#уточнения-от-подзадач). Отмена родителя останавливает незавершённых потомков. После завершения задач помощника можно освободить через `await helper.dispose()`. Если проверка `beforeFork` ещё идёт, задача ждёт решения. При запрете она получает `rejected` с кодом `FORK_ACCESS_DENIED`.

- **Владелец** хранит задачу и её журнал. В реестре исполнителя вторая запись не появляется. Правила `sequential` и `reject` действуют на весь исходный контекст, включая передачи разным агентам.
- **Исполнитель** предоставляет очередь, модель, инструкцию и окно контекста. Ему передаётся текущее поручение без истории других задач владельца. После назначения `event.agentId` и `context.agentId` инструмента указывают на исполнителя. Инструменты ограничены списком задачи и правами инициатора, владельца и исполнителя.
- **Лимиты** задачи сужаются до ограничений исполнителя. Актуальные значения доступны через `task.limits` у всех ссылок на запись. Время и токены подзадачи учитываются в общем бюджете дерева. Заполнение очереди исполнителя даёт `rejected` с кодом `QUEUE_FULL`.

Если модель родителя уже дала итоговый ответ, а принятые через `delegate()` подзадачи ещё работают, runtime сохраняет ответ и освобождает место для потомков. У родителя остаётся статус `working`. В `agent.stats` он учитывается в `waiting`. После завершения потомков родитель снова получает место и публикует сохранённый результат без повторного запроса к модели. Ответы подзадач доступны через их собственные записи. Даже при одном месте у общего исполнителя родитель может дождаться потомка.

### Создание и версии артефактов

Артефакт хранит снимок данных в `Volume`. Для публикации из JS используйте `Artifact.builder()` и передайте результат `build()` в `create()`. У контекста и его задач общая нумерация версий для каждого имени. Номер назначается после записи файла, начиная с нуля.

```js
const agent = Agent.get("stock_assistant");
const context = agent.contexts.create(Context.builder().build());
const initial = await context.artifacts.create(
    Artifact.builder()
        .setName("report.json")
        .setData({sku: "A-17", quantity: 12})
        .setMetadata({warehouse: "main"})
        .build()
);
const updated = await initial.update({sku: "A-17", quantity: 10});
const restored = await initial.restore();
console.log(initial.version, updated.version, restored.version); // 0 1 2
console.log((await updated.json()).quantity); // 10
console.log((await initial.latest().json()).quantity); // 12
```

- `context.artifacts.create()` работает до запуска первой задачи. У такой версии нет `taskId`, событие в задаче не создаётся.
- `task.artifacts.create()` доступен до завершения задачи, в том числе в `created`. Результат виден в обеих коллекциях. Задача получает событие `artifact` с действием `created` или `restored`. В журнале сохраняются ID версии, имя, номер, размер и MIME-тип. Содержимое и пользовательские метаданные остаются у версии.
- С `[runtime.database]` реестр [записывает метаданные версии](ai/memory.md#публикация-и-восстановление-входных-версий), номер и событие задачи одной транзакцией. Содержимое хранится на томе. Пока идёт генерация ответа модели или запись перехода, публикация в задаче может вернуть `TASK_INVALID_STATE`. В контексте можно публиковать версии независимо от генерации.
- `update(data)` и `restore()` публикуют новую версию в исходной коллекции с теми же именем, MIME-типом и метаданными. Первое действие записывает новые данные, второе копирует выбранную версию. Запись через завершённую задачу возвращает `TASK_CLOSED`. Для самостоятельной копии в контексте используйте `context.artifacts.create()` с `setData(await original.read())` и `setMimeType(original.mimeType)`.
- В режиме `strict` чтение требует `view`, публикация из JS дополнительно требует `emit` на агента. Сохраняются проверки инициатора и прав на задачу. Публикация из JS сама по себе не передаёт данные модели или внешнему агенту.

#### Источники и чтение

Задайте непустое имя через `setName()` и один источник. В `setMetadata()` можно передать JSON-объект. `setMimeType()` задаёт MIME-тип явно.

| Источник | MIME-тип по умолчанию | Чтение |
|---|---|---|
| `setData("текст")` | `text/plain` | `await version.text()` |
| `setData({count: 1})` и другие JSON-данные | `application/json` | `await version.json()` |
| `setData(uint8Array)` или `setData(bytes)` | `application/octet-stream` | `await version.read()` |
| `setData(image)` | `image/jpeg` | `await version.image()` при включённой возможности `image` |
| `setFile(file)` из Volume | `application/octet-stream` | `await version.read({offset: 0, length: 64})` |

`setData()` фиксирует значение при вызове. Для `setFile()` нужны возможность `volume` и право `read` на исходный том. Файл копируется при выполнении `create()`, последующие изменения исходника не меняют артефакт.

```js
const instructions = await context.artifacts.create(
    Artifact.builder()
        .setName("instructions.pdf")
        .setFile(Volume.get("documents").get("instructions.pdf"))
        .setMimeType("application/pdf")
        .build()
);
```

`get(name, {version})` выбирает конкретную версию. Без номера возвращается последняя доступная версия в коллекции. Для отсутствующей версии возникает `ReferenceError`. `find({filter})` возвращает доступные версии в порядке публикации. Методы `previous()`, `next()`, `latest()` и `versions.find({filter})` работают с тем же именем во всём контексте. Если соседней версии нет, возвращается `undefined`. Поиск и навигация синхронные.

Для каждой версии действуют [лимиты размера и квоты](#лимиты-задачи). При ошибке записи предыдущие версии сохраняются.

#### Восстановление артефактов после перезапуска

Для чтения версий после перезапуска выделите агенту именованный том с правом записи. Если локальные задачи и контексты хранятся в `[runtime.database]`, сведения о версиях Spore читает из SurrealDB. Без системной БД включите сохранение индекса на томе через `persist = true`.

```toml
[[volume]]
id = "reports"
path = "./reports"

[[agent]]
id = "accountant"
model = "chat"
instruction = "Готовь отчёты."

[agent.artifacts]
volume = "reports"
persist = true
```

Вместо `volume` у агента можно указать общий `artifact_volume` в секции `[runtime]`. Без настроенного тома параметр `persist = true` вызывает ошибку конфигурации. Храните индекс и содержимое версий вместе. Используйте один записывающий процесс и доверенный том без прямого доступа посторонних модулей. Для агентов с `persist = true` на одном томе Spore создаёт отдельные каталоги. Файлы без записи в индексе или системной БД автоматически не импортируются.

```js
const agent = Agent.get("accountant");
for (const ctx of agent.contexts.find()) {
    const reports = ctx.artifacts.find({filter: v => v.name === "report.txt"});
    if (reports.length) console.log(ctx.id, await reports.at(-1).text());
}
```

- Восстанавливаются контексты с публикациями, их режим конкурентности, версии, метаданные, закрепления, счётчики номеров и занятое место. После удаления всех версий контекст сохраняет счётчики. TTL отсчитывается от исходной публикации. При запуске Spore проверяет ограничения до старта обработчиков.
- С системной БД и именованным томом `ctx.artifacts` и `task.artifacts` доступны после перезапуска и при `persist = false`. Для [выборки из БД](ai/memory.md#выборки-и-удаление-версий) достаточно получить контекст или архивную задачу с правами прежнего инициатора. Без системной БД для восстановления нужен индекс на томе, для доступа из задачи нужен также [журнал задач](#журнал-незавершённых-вызовов).
- У результата задачи сохраняется `taskId`. Результаты открытой задачи защищены от удаления. После удаления задачи версия остаётся в контексте. Для результатов архивной задачи `update()` и `restore()` дают `TASK_CLOSED`. Новую версию можно создать через `ctx.artifacts.create()`.
- Для JS-инстанса привязка между запусками идёт по ID группы `[[instance]]` с `max = 1`. Новый процесс выдаёт доступ первому запуску этой группы с проверкой текущих прав на агента. Не передавайте её ID другому обработчику. Внутри процесса доступ остаётся привязанным к ID инстанса. Для именованных агентов и внешних инициаторов используются их идентификаторы `agent:` и `principal:`. Неоднозначный инициатор, например инстанс группы с `max > 1`, получает `ARTIFACT_INITIATOR_UNSUPPORTED` при публикации. Временные агенты собственный индекс не сохраняют.
- При `persist = true` повреждение индекса, отсутствие файла опубликованной версии или несовпадение размера и SHA-256 останавливают запуск. Если удаление прервалось, версия восстанавливается только при наличии целого файла. При сбое записи индекса (`ARTIFACT_INDEX_FAILED`) без системной БД публикация откатывается. Если системная БД уже подтвердила публикацию, файл и запись версии сохраняются. Runtime пишет ошибку в лог и при следующем запуске [восстанавливает пропущенную версию в индексе](ai/memory.md#публикация-и-восстановление-входных-версий). Если ответ БД потерян и подтвердить запись не удалось, вызов возвращает `DATABASE_OUTCOME_UNKNOWN`. Перед повторной публикацией проверьте результат после перезапуска, иначе можно создать ещё одну версию. Если БД подтвердила закрепление, при сбое обновления индекса оно сохраняется в БД. Без БД ошибка записи индекса отменяет закрепление. При удалении runtime сначала записывает намерение в индекс, если он включён, затем удаляет выбранные версии из системной БД одной транзакцией. Сбой после фиксации оставляет служебную запись для завершения удаления файла при запуске.

#### Удаление и хранение версий

По умолчанию автоматическая очистка выключена. Внутри `[[agent]]` можно задать любое сочетание ограничений.

```toml
[agent.artifacts]
max_versions = 20
max_count = 1000
ttl = "30d"
```

- `max_versions` ограничивает число версий одного имени в контексте, `max_count` — число версий владельца во всех его контекстах. Оба значения должны быть положительными целыми. При публикации Spore сохраняет самые новые версии, которые укладываются в оба ограничения.
- `ttl` задаёт срок от публикации каждой версии. Укажите положительную длительность с единицей `ms`, `s`, `m`, `h` или `d`. Примерно раз в секунду Spore проверяет все заданные ограничения, даже если новых публикаций нет.
- Закреплённые версии, результаты незавершённых задач и версии, которые сейчас читаются или копируются при восстановлении, могут оставаться сверх лимитов. Они занимают место в `max_storage_size`. Квота проверяется до записи, поэтому для публикации новой версии нужно свободное место ещё до очистки.

```js
const report = context.artifacts.get("report.pdf");
report.pin();
console.log(report.pinned); // true
report.unpin();
await report.delete(); // только выбранная версия
```

`pin()` и `unpin()` синхронны. Повторный вызов с тем же состоянием ничего не меняет. В открытой задаче изменение даёт событие `artifact` с действием `pinned` или `unpinned`. Журнал завершённой задачи не меняется.

Для удаления всех доступных версий имени вызовите `await context.artifacts.delete("report.pdf")`, для всей коллекции контекста — `await context.artifacts.clear()`. Закрепление защищает только от автоматической очистки. В режиме `strict` дополнительно к `view` требуется `manage` для изменения закрепления и `delete` для ручного удаления.

При включённой системной БД автоматическая очистка пропускает версии, которые служат входом незавершённой задачи или указаны в сохранённых версиях знаний. Завершение задачи снимает защиту её входов со стороны БД. Ссылка из знания защищает файл, пока она хранится в БД. Остальные просроченные версии можно удалить в том же проходе.

Перед удалением Spore проверяет права и занятость всех выбранных версий. При попытке удалить результат открытой задачи или занятую версию операция завершается с `ARTIFACT_IN_USE` до удаления файлов. При ошибке тома (`ARTIFACT_DELETE_FAILED`) уже удалённые файлы не восстанавливаются. Каждое успешное удаление освобождает квоту. Номер версии не используется повторно, даже если удалены все версии имени. Чтение через старую ссылку даёт `ARTIFACT_DELETED`.

### Внешний агент по A2A

Для исходящего обращения укажите адрес карточки. У внешнего агента нет локальных `model`, `instruction` и `tools` в TOML. В JS свойства `model` и `instruction` отсутствуют, список инструментов пуст. Использовать такого агента как источник для `fork()` нельзя.

```toml
[[agent]]
id = "carrier"
description = "Уточняет дату доставки заказа."

[agent.a2a]
card_url = "https://carrier.example/.well-known/agent-card.json"
# http_client = "external"
```

```js
const carrier = Agent.get("carrier");
const request = Task.builder().setMessage("Когда доставят заказ 42?").build();
const task = carrier.tasks.create(request);
carrier.run(task);
await task.wait();
if (task.status === "inputRequired") {
    const question = task.events.find({filter: e => e.type === "inputRequired"}).at(-1);
    console.log(question.data.question);
    await task.send({message: "Склад № 2", callId: question.data.callId});
    await task.wait();
}
if (task.status === "completed") console.log(task.result.message.content);
```

Для делегирования зарегистрируйте задачу у владельца и вызовите `task.delegate(carrier)`. Действуют [обычные права и список адресатов](#локальное-делегирование). Вопросы от делегированных подзадач получает [корень дерева](#уточнения-от-подзадач).

- `Agent.get()` и регистрация задачи не обращаются к удалённому агенту. При первой отправке runtime загружает карточку системным клиентом или через `http_client`. В режиме `strict` внешнему агенту требуется право `request` на именованный клиент. Его настроенные заголовки идут и на запрос карточки, и на вызов агента.
- Runtime выбирает первый интерфейс `JSONRPC` версии `1.0` с теми же схемой, хостом и портом, что у карточки. Выбор сохраняется до остановки runtime. Используйте HTTPS. HTTP допускается для loopback и `localhost`. Переходов по редиректам нет.
- Клиент отправляет текущую текстовую реплику. К первой реплике можно [приложить выбранные версии](#отправка-версий-по-a2a). Событие `a2aSend` фиксирует новый `messageId` до отправки. Локальные ID, история, метаданные и инструкции остаются в Spore. Одна отправка расходует один шаг вместе с наблюдением и восстановлением связи. Число токенов внешней модели неизвестно.
- Прямой ответ `Message` завершает задачу без `remoteId`. Для `Task` доступны `remoteId` и `remoteContextId`. Ответ на уточнение использует оба ID. Новая задача в том же локальном контексте для того же исполнителя может использовать `remoteContextId` завершённой задачи, без её `remoteId`.
- Для завершённой задачи runtime объединяет текстовые артефакты через перевод строки. При отсутствии текстовых артефактов берёт текст из `status.message`. Если есть только файлы без сообщения, `task.result.message.content` содержит пустую строку. Каждый текстовый, бинарный или JSON-артефакт доступен как [отдельная версия](#версии-артефактов-a2a). При ответах `failed`, `rejected` и `canceled` локальная задача получает соответствующий статус. Запрос авторизации даёт `A2A_UNSUPPORTED_STATE`.

#### Отправка версий по A2A

Передайте объект внешнего агента вторым аргументом `setArtifacts()`. В примере локальный агент `coordinator` делегирует задачу агенту `carrier`. В коллекции `context.artifacts` может быть несколько версий файла.

```js
const carrier = Agent.get("carrier");
const file = context.artifacts.get("items.json", {version: 0});
const request = Task.builder()
    .setMessage("Проверь список позиций.")
    .setArtifacts([file], carrier)
    .build();
const task = coordinator.tasks.create(request);
task.delegate(carrier);
await task.wait();
```

- Для прямого запуска можно использовать `carrier.run(carrier.tasks.create(request))`. Действуют обычные права на источник, запуск и делегирование. Вызов `setArtifacts([file])` без адресата сохраняет только локальный доступ. Если получатель не указан или выбран другой внешний агент, регистрация у него или делегирование ему завершаются с `ARTIFACT_REMOTE_UNSUPPORTED` до сетевого запроса.
- Клиент сверяет MIME-тип с `defaultInputModes` карточки. Поддерживаются точное совпадение, тип со звёздочкой и `*/*`. Используйте MIME-тип без параметров и простое имя файла без разделителей пути. Неподдерживаемый тип или недопустимое имя дают `A2A_UNSUPPORTED_PART`. Общий размер вложений до кодирования ограничен `maxArtifactBytes` задачи. Превышение даёт `STORAGE_LIMIT`.
- Клиент проверяет контрольную сумму каждой версии и отправляет её в [части сообщения A2A](https://a2a-protocol.org/latest/specification/) с полями `filename`, `mediaType` и содержимым в `raw` (Base64) или [`data`](#структурированные-данные-a2a). Вложения идут в порядке выбора. Метаданные, локальные ID, номер версии и путь тома остаются в Spore. Ответ на уточнение передаёт только новую реплику.
- У внешнего агента остаётся копия содержимого даже после удаления локальной версии. На сервере Spore [разрешите приём вложений](#приём-вложений-по-a2a) для нужных MIME-типов.

#### Структурированные данные A2A

При передаче содержимого `application/json` внутри сообщения клиент и сервер выбирают [`Part.data`](https://a2a-protocol.org/latest/specification/#416-part), если разбор и повторная сериализация JSON в Spore сохраняют исходные байты. Иначе Spore отправляет `raw`, чтобы сохранить форматирование и контрольную сумму. Остальные типы файлов всегда передаются в `raw`.

```js
const file = await context.artifacts.create(
    Artifact.builder().setName("items.json").setData({qty: 17}).build()
);
const request = Task.builder().setMessage("Проверь количество в items.json")
    .setArtifacts([file], carrier).build();
const task = carrier.run(carrier.tasks.create(request));
await task.wait();
if (task.status === "completed" && task.artifacts.find({filter: a => a.name === "report.json"}).length) {
    const report = await task.artifacts.get("report.json").json();
}
```

В `data` допустимы объект, массив, строка, число, логическое значение и `null`. Если задан `mediaType`, Spore принимает только `application/json`. Значение сохраняется как компактный JSON в UTF-8. Например, `{"data":"null"}` даёт строку после `json()`, а `{"data":null}` даёт `null`. Размер считается по байтам JSON. В текст реплики данные автоматически не подставляются.

#### Наблюдение за удалённой задачей

Клиент выбирает способ наблюдения по [карточке A2A](https://a2a-protocol.org/latest/specification/). Для обоих вариантов JS использует `task.wait()` и `task.events`. При переходе в `TASK_STATE_SUBMITTED` или `TASK_STATE_WORKING` событие `a2aStatus` содержит `data.state`, `data.remoteId` и `data.remoteContextId`. Повтор того же состояния в пределах шага нового события не создаёт.

- При `capabilities.streaming = true` клиент вызывает `SendStreamingMessage` и читает SSE. Первый ответ содержит сообщение или снимок задачи. Дальше клиент проверяет ID задачи и контекста в каждом обновлении. Фрагменты с `append: true` дополняют артефакт с тем же `artifactId`. При замене старые фрагменты отбрасываются. После завершения задачи текст доступен через `task.result`, а файлы через `task.artifacts`.
- Если поток оборвался после получения ID, клиент сверяет состояние через `GetTask`. Для активной задачи он один раз за шаг вызывает `SubscribeToTask`. Новый снимок заменяет накопленные данные. При повторном обрыве клиент переходит на опрос. Если к моменту завершения остался незакрытый фрагмент с `lastChunk: false`, клиент запрашивает полный результат через `GetTask`.
- Если карточка не объявляет потоковую поддержку, клиент вызывает `SendMessage` с `returnImmediately: true` и опрашивает `GetTask` с интервалом от 100 мс до 1 с.

При сетевой ошибке или HTTP 408, 429 и 5xx клиент повторяет `GetTask` до двух раз. Отправка реплики автоматически не повторяется. Если ответ на продолжение потерян, клиент проверяет задачу по известному ID. Если сервер по-прежнему возвращает тот же вопрос с прежним `messageId`, задача завершается с `A2A_SEND_UNKNOWN`. Без удалённого ID сверить результат нельзя.

#### Перезапуск клиента A2A

При настроенной `[runtime.database]` клиент продолжает зарегистрированные задачи из [системной БД](ai/memory.md#выполнение-и-a2a). Отдельный журнал не требуется. Новая задача в том же диалоге может использовать сохранённый `remoteContextId`, пока доступна история завершённой задачи с тем же инициатором и адресатом. Внешний ID задачи при этом не переносится.

Без системной БД включите [журнал](#журнал-незавершённых-вызовов) у владельца задачи. При восстановлении только из журнала задачи с локальными ссылками из `setArtifacts()` автоматически не продолжаются. Для `external.run(task)` это секция агента с `[agent.a2a]`. Для `task.delegate(external)` настройте журнал у локального владельца. Если владелец создан через `fork()`, используйте журнал его именованного предка.

Перед отправкой Spore ждёт подтверждения записи `a2aSend` с `messageId`. При ошибке записи запрос не уходит. Повторный запуск проверяет права, конфигурацию агента и HTTP-клиент. Перед обращением к удалённой задаче клиент заново получает карточку и сверяет адрес интерфейса и `tenant`. При смене адресата продолжение завершается с `RECOVERY_FAILED`.

| Что успел записать клиент | Что происходит после перезапуска |
|---|---|
| Задача в очереди до отправки | Клиент отправляет реплику при получении слота. |
| Начало отправки без `remoteId` | Задача получает `A2A_SEND_UNKNOWN`. Сервер мог принять запрос. Проверьте результат у адресата до новой попытки. |
| Отправка или наблюдение с известным `remoteId` | Клиент запрашивает `GetTask`, проверяет ID задачи и контекста и продолжает подписку или опрос в том же шаге. Повторной отправки нет. |
| `inputRequired` | Сохраняются вопрос, `callId` и срок ответа. Для вопроса от подзадачи используйте `root.send()`. После отправки ответа возврат прежнего вопроса при сверке даёт `A2A_SEND_UNKNOWN`. |
| Отмена без подтверждения | `cancelStatus` становится `unknown`. Клиент автоматически не повторяет `CancelTask`. |
| Итоговый ответ | Доступны локальный результат и сохранённые удалённые ID. Сетевой запрос не нужен. |

В системной БД версии полученных файлов и отложенный ответ фиксируются вместе. Если выполнение прервалось после этой записи, клиент завершает задачу без повторного импорта файлов. При восстановлении только из журнала сбой во время записи версий удалённых артефактов блокирует продолжение с `RECOVERY_FAILED`. Проверьте сохранённые версии перед повторным запуском задачи.

#### Версии артефактов A2A

После получения `TASK_STATE_COMPLETED` клиент сохраняет текстовые, бинарные и JSON-артефакты на томе владельца задачи. `task.artifacts` показывает результаты этой задачи, `context.artifacts` — доступные версии в диалоге. Для поиска и чтения требуется `view` на владельца и доступ к задаче. Выдавать JS-модулю доступ ко всему тому не требуется.

`get(name)` выбирает последнюю версию внутри коллекции. Для каждого имени в контексте нумерация начинается с нуля. Ссылка `Artifact` остаётся привязана к выбранной версии. Если версия недоступна, `get()` выбрасывает `ReferenceError`. Методы `get()` и `find()` синхронные.

Пример для завершённой задачи внешнего агента Spore.

```js
const context = carrier.contexts.get(task.contextId);
const answer = task.artifacts.get("answer.txt");
const versions = context.artifacts.find({filter: a => a.name === answer.name});
const original = context.artifacts.get(answer.name, {version: 0});
console.log(answer.id, answer.version, versions.length, await original.text());
const prefix = await answer.read({offset: 0, length: 64});
```

- У версии A2A есть `id`, `name`, `version`, [`pinned`](#удаление-и-хранение-версий), `contextId`, `taskId`, `metadata`, `createdAt`, `size` в байтах, `mimeType` и `checksum` (SHA-256 в hex). `text()` возвращает строку, `read()` — `Uint8Array`. При чтении диапазона проверяется контрольная сумма всей версии. Изменённые данные дают `ARTIFACT_CORRUPT`.
- В одном артефакте допустимы текстовые части, части `raw`, одна часть [`data`](#структурированные-данные-a2a) или одна [защищённая ссылка](#защищённые-ссылки-a2a) в `url`. Смешение форматов и попытка склеить несколько значений `data` прерывают публикацию всего набора. У текстовых результатов MIME-тип `text/plain`. Для `raw` клиент берёт `mediaType` первой части или `application/octet-stream`. Каждую часть Base64 он декодирует отдельно и объединяет байты в порядке получения. Конфликт имён или типов между фрагментами и недопустимый Base64 также блокируют публикацию.
- Имя берётся из `name`, затем для `raw`, `data` и `url` из `filename` первой части, в остальных случаях из `artifactId`. Сервер Spore называет текстовый результат `answer.txt`. Внешнее имя служит ключом поиска. Для имени файла runtime генерирует UUID.
- Публикация создаёт событие `artifact` с `data.action === "created"` и метаданными без содержимого. Частичные обновления SSE версий не создают.
- В прямом ответе `Message` и в `status.message` при отсутствии текстовых артефактов каждая часть `data` создаёт версию под именем `filename` или `data.json`. Текст сообщения остаётся в `task.result.message.content`. При ответе только с `data` эта строка пуста. Уточнения остаются текстовыми.
- Владелец может указать `volume` в `[agent.artifacts]`. Если он не указан, используется `[runtime].artifact_volume`, затем временный служебный том. Выделите для хранения отдельный том с ограниченным доступом. При прямом доступе к тому действуют права самого тома.
- Временный том удаляется при остановке runtime. На настроенном томе файлы сохраняются. Для [восстановления индекса](#восстановление-артефактов-после-перезапуска) включите `persist` у владельца задачи.

#### Отмена удалённой задачи

`await task.cancel()` ждёт решения по запросу отмены этой задачи. До отправки сообщения отмена локальная. Если первый `SendMessage` уже отправлен, клиент ждёт ID для `CancelTask`. Одновременные запросы отмены одной задачи объединяются. Отменить можно и задачу в `inputRequired`.

| `task.cancelStatus` | Что произошло |
|---|---|
| `undefined` | Удалённую отмену не запрашивали. |
| `pending` | Клиент ждёт ID или ответ сервера. До решения `task.send()` недоступен. |
| `confirmed` | Сервер подтвердил отмену. Статус задачи — `canceled`. |
| `rejected` | Сервер отклонил запрос или задача уже завершилась. Доступный результат сохраняется. |
| `unsupported` | Сервер не поддерживает отмену. |
| `unknown` | Клиент не смог подтвердить исход. Удалённая работа может продолжаться. |

При потере ответа на `CancelTask` клиент сверяет состояние через `GetTask`. Если задача осталась активной, опрос продолжается. При отмене локального родителя проверяйте `cancelStatus` у каждой удалённой подзадачи отдельно. Родитель может завершиться раньше. Истечение локального срока и остановка runtime не гарантируют отмену на сервере.

[Клиент A2A](../crates/agent/src/registry/a2a.rs) · [Интеграционные тесты](../crates/server/tests/tasks.rs)

### Публикация агента по A2A

Вложенная секция `[[agent.expose]]` публикует локального агента на существующем HTTP-сервере. Обработчик работает в Rust. Модуль JS для этих маршрутов не нужен. Пример предполагает настроенную модель `assistant`. Замените значение `token` на свой секрет.

```toml
[access]
mode = "strict"

[[http-server]]
id = "agents"
listen = "127.0.0.1:8080"

[[principal]]
id = "warehouse_client"
[[principal.access.agent]]
id = "warehouse"
actions = ["view", "run", "send", "manage"]
[[principal.access.tool]]
id = "request_input"
actions = ["view", "call"]

[[agent]]
id = "warehouse"
name = "Склад"
description = "Уточняет склад для отгрузки"
model = "assistant"
instruction = "Если склад неизвестен, спроси через request_input."
tools = ["request_input"]
[[agent.access.model]]
id = "assistant"
actions = ["run"]
[[agent.access.tool]]
id = "request_input"
actions = ["view", "call"]

[[agent.expose]]
http_server = "agents"
path = "/a2a"
card_path = "/.well-known/agent-card.json"

[[agent.expose.clients]]
principal = "warehouse_client"
token = "replace-with-secret"

[[agent.expose.skills]]
id = "shipping"
name = "Отгрузка"
description = "Выбор склада"
tags = ["warehouse"]
```

- Публичный GET по `card_path` возвращает карточку с описанием, адресом JSON-RPC, схемой авторизации и явно перечисленными навыками. Путь по умолчанию — `/.well-known/agent-card.json`. При отсутствии `name` публикуется ID агента. Инструкция, модель, инструменты и токены в карточку не попадают.
- Для локального адреса с фиксированным портом URL берётся из `listen` и `path`. Для внешнего доступа укажите в `[[agent.expose]]` полный `public_url = "https://agents.example/a2a"` с тем же путём. Эта настройка задаёт адрес в карточке. TLS нужно завершать на обратном прокси, а прямой доступ к HTTP-порту ограничить. Заголовок `Host` на карточку не влияет.
- POST по `path` принимает JSON-RPC 2.0 с заголовками `Content-Type: application/json`, `A2A-Version: 1.0` и `Authorization: Bearer <token>`. Если клиент не задаёт версию в заголовке, используйте [параметр запроса](https://a2a-protocol.org/latest/specification/#361-client-responsibilities) `?A2A-Version=1.0`. Spore проверяет все переданные значения. Отсутствие версии, пустое значение или другая версия дают `-32009`. У каждой публикации должен быть хотя бы один клиент. Неизвестный токен даёт HTTP 401. В режиме `strict` нехватка прав даёт HTTP 403. В остальных режимах действуют [общие правила доступа](ai/access.md). Токен обязателен во всех режимах.
- Инициатор определяется по токену. Чужие задачи и контексты недоступны даже по известному ID. Для чужой и отсутствующей задачи возвращается один код `-32001`. Если несколько токенов привязаны к одному `principal`, у них общий доступ к его задачам.

| Метод | Права на агента в `strict` | Результат |
| --- | --- | --- |
| `SendMessage` или `SendStreamingMessage` без `message.taskId` | `view`, `run` | Новая задача в новом или указанном `message.contextId`. |
| `SendMessage` или `SendStreamingMessage` с `message.taskId` | `view`, `send` | Продолжение задачи в `inputRequired`. Если передан `contextId`, он должен совпадать. |
| `GetTask` | `view` | Текущий снимок задачи по `params.id`. |
| `SubscribeToTask` | `view` | Подписка на задачу по `params.id`. Для завершённой задачи возвращается `-32004`. |
| `CancelTask` | `view`, `manage` | Отмена активного дерева по `params.id`. Для завершённой задачи возвращается `-32002`. |

**Клиентские идентификаторы контекста.** По умолчанию для нового диалога опустите `contextId`. В следующих запросах передавайте UUID, который вернул Spore. Если клиент сам задаёт имя диалога с первой реплики, включите `accept_client_contexts = true` в `[[agent.expose]]`. Например, для исходящего плагина OpenClaw укажите у партнёра URL `https://spore.example/a2a?A2A-Version=1.0` и `outboundToken` с токеном инициатора.

- Имя должно быть непустым, без управляющих символов, длиной до 512 байт UTF-8. UUID зарезервированы за Spore. Отсутствующий или чужой UUID по-прежнему даёт `-32001`.
- При первом обращении с именем без `taskId` сервер создаёт контекст. Повтор имени у той же пары агент и инициатор открывает новую задачу в том же диалоге. Другой инициатор с таким же именем получает свой диалог. Для продолжения по `taskId` можно опустить `contextId` или передать исходное имя.
- В JSON-RPC и SSE клиент видит переданное имя. Внутренние API и хранилище используют локальный UUID. При подключении `[runtime.database]` соответствие сохраняется после перезапуска и очистки задач. При использовании только журнала Spore восстанавливает имена для сохранённых задач. [Проверки совместимости](ai/a2a.md#проверка-совместимости).

Пример первого запроса к `/a2a`.

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "SendMessage",
  "params": {
    "message": {
      "role": "ROLE_USER",
      "messageId": "order-42-1",
      "parts": [{"text": "Подготовь отгрузку заказа 42"}]
    }
  }
}
```

По умолчанию `SendMessage` ждёт завершения или уточнения и возвращает `result.task`. Вопрос приходит в `status.message.parts`, итоговый текст — в `artifacts[0].parts`. За текстом могут идти [выбранные файлы](#публикация-результатов-по-a2a). Для длительных операций передайте `params.configuration.returnImmediately = true` и опрашивайте `GetTask`. Во время локальной паузы, ожидания подтверждения или автоматической обработки уточнения `GetTask` возвращает `TASK_STATE_WORKING`. Через A2A подтвердить инструмент нельзя. При разрыве HTTP-соединения принятая задача продолжает выполняться.

Для получения событий замените метод в примере на `SendStreamingMessage`. Сервер объявляет `capabilities.streaming = true` и возвращает `text/event-stream`. Каждое поле `data` содержит ответ JSON-RPC с ID запроса. Первым идёт `result.task`, затем изменения состояния в `result.statusUpdate`. Перед статусом `TASK_STATE_COMPLETED` сервер выдаёт по одному `result.artifactUpdate` для текста и каждого выбранного файла. Если задача уже завершена при повторе запроса, результат входит в первый снимок.

Поток закрывается при завершении задачи или запросе ввода. Для ответа на вопрос отправьте новую реплику с `message.taskId`. Для восстановления наблюдения вызовите `SubscribeToTask` с `params.id`. Первый ответ содержит актуальный снимок, промежуточные события за время разрыва не воспроизводятся.

У каждой новой реплики должен быть новый `messageId`. Повтор той же реплики с тем же ID возвращает состояние задачи. С `[runtime.database]` это работает и после перезапуска, включая ответы на уточнения и завершённые задачи. Для проверки повтора Spore сохраняет контрольную сумму входных файлов. Сами файлы удаляются из записи задачи при её завершении. Изменённый текст или другой набор допустимых вложений с прежним ID даёт `-32602`. После [очистки журнала](#очистка-журнала-задач) повтор с прежним ID даёт `-32001`. Защита от дублей действует в пределах агента и инициатора. Для задач с [контрольной точкой](#журнал-незавершённых-вызовов) восстанавливаются также ID принятых сообщений, включая ответы на уточнения.

На втором экземпляре Spore задайте [внешнего агента](#внешний-агент-по-a2a) с именованным клиентом. В режиме `strict` добавьте агенту право `request` на этот клиент.

```toml
[[http-client]]
id = "warehouse_http"
base_url = "http://127.0.0.1:8080/"
headers = { Authorization = "Bearer replace-with-secret" }

[[agent]]
id = "warehouse"
[agent.a2a]
card_url = "http://127.0.0.1:8080/.well-known/agent-card.json"
http_client = "warehouse_http"
```

[Сервер A2A](../crates/agent/src/registry/a2a/server.rs) · [Проверка двух экземпляров Spore](../crates/server/tests/http/a2a_tests.rs)

#### Приём вложений по A2A

По умолчанию сервер принимает только текст. Чтобы разрешить вложения, добавьте `artifact_input_modes` в нужную секцию `[[agent.expose]]`. У каждой публикации свой список. Например, для JSON и обычного текста укажите в [конфигурации сервера](#публикация-агента-по-a2a) следующие параметры.

```toml
[[agent.expose]]
http_server = "agents"
path = "/a2a"
artifact_input_modes = ["application/json", "text/plain"]

[[agent.expose.clients]]
principal = "warehouse_client"
token = "replace-with-secret"
```

Сервер добавляет разрешённые типы в `defaultInputModes` карточки. Указывайте точные MIME-типы без параметров и шаблонов. Наличие `text/plain` в карточке само по себе означает поддержку текстовой реплики. Для файла с таким типом требуется явное разрешение в конфигурации.

Отправьте [выбранную версию из JS](#отправка-версий-по-a2a) или передайте в `params.message` запроса `SendMessage` либо `SendStreamingMessage` текст и файл. В примере файл `items.json` содержит `{"qty":17}`.

```json
{
  "role": "ROLE_USER",
  "messageId": "items-1",
  "parts": [
    {"text": "Прочитай items.json через artifact_read и назови количество."},
    {"filename": "items.json", "mediaType": "application/json", "data": {"qty": 17}}
  ]
}
```

- Вложения допустимы только при создании задачи. Для ответа на уточнение с `taskId` отправляйте текст. Текст задания обязателен.
- Для [`data`](#структурированные-данные-a2a) разрешите `application/json` в `artifact_input_modes`. При отсутствии `filename` сервер использует `data.json`. Каждая часть создаёт отдельную входную версию. Имя должно быть простым, без пути.
- Для передачи точных байтов файла нужна одна часть `raw` с Base64 и простым именем `filename` без пути. Если `mediaType` отсутствует, проверяется разрешение на `application/octet-stream`. Сервер проверяет объявленный тип и формат передачи. Содержимое конкретного формата проверяет прикладной код.
- Права на запуск проверяются до обработки файлов. Суммарный размер декодированных вложений ограничен `max_artifact_size`. Файлы занимают место в `max_storage_size` владельца до завершения задачи и освобождения читателей. При недопустимой части или нехватке места сервер отвечает `-32005` без регистрации задачи. Лимит тела HTTP-запроса действует на весь JSON с Base64.
- Файлы доступны только как [входы задачи](#входные-артефакты-задачи). Для чтения из модели явно подключите `artifact_list` и `artifact_read` и выдайте необходимые права. Селектор первого файла в примере — `{"artifact":"items.json","version":0,"input":true}`. Номера одноимённых файлов назначаются с нуля в порядке передачи. Байты можно читать из [локального инструмента](#чтение-артефакта-из-локального-инструмента). Вложения не публикуются в контексте, результатах или снимках A2A. Результат вызова инструмента может попасть в историю и ответ модели.
- При повторе `messageId` сервер сверяет текст, порядок файлов, имена, типы и содержимое. Во время выполнения входы хранятся в памяти. При включённом [журнале](#журнал-незавершённых-вызовов) контрольная точка продолжаемой задачи содержит и байты, и локальные ID входов. После успешной записи конечного состояния для сверки остаётся контрольная сумма набора. Защитите доступ к журналу.

#### Публикация результатов по A2A

По умолчанию сервер выдаёт только итоговый текст в `answer.txt`. Для выдачи файлов укажите в `[[agent.expose]]` точные MIME-типы и подключите агенту инструмент `artifact_publish`. Пример использует сервер `agents` и инициатора `warehouse_client` из [настроек публикации](#публикация-агента-по-a2a).

```toml
[[agent]]
id = "reporter"
model = "assistant"
instruction = "Создай отчёт items.json через artifact_create. Передай имя и полученный номер версии в artifact_publish."
tools = ["artifact_create", "artifact_publish"]

[[agent.expose]]
http_server = "agents"
path = "/reports"
card_path = "/reports/card.json"
artifact_output_modes = ["application/json"]

[[agent.expose.clients]]
principal = "warehouse_client"
token = "replace-with-secret"
```

В режиме `strict` выдайте агенту и инициатору права `view` и `call` на оба инструмента, а также `view` и `emit` на агента-владельца. Для запуска по A2A инициатору также требуется `run`. Подключайте публикацию только для задач, которым разрешено передавать файлы вызывающей стороне. Если решение принимает локальный обработчик, он может [запросить подтверждение](#подтверждение-вызова-инструмента) через `beforeTool`. Через A2A подтвердить вызов нельзя.

1. Вызов `artifact_create` с аргументами `{"artifact":"items.json","data":{"qty":17}}` создаёт версию в задаче. Само создание не открывает файл клиенту.
2. Если в ответе вернулся номер `0`, вызов `artifact_publish` с аргументами `{"artifact":"items.json","version":0}` выбирает именно эту версию и возвращает `{"published":true,"version":0}`. В журнале появляется событие `artifact` с `action: "published"`. Повторный выбор той же версии не дублирует файл. Новая версия с тем же именем не заменяет выбранную.
3. Только при `TASK_STATE_COMPLETED` сервер добавляет выбранные версии в порядке выбора после `answer.txt`. Для каждой версии он выдаёт одну часть с полями `filename`, `mediaType` и содержимым в `raw` (Base64) или [`data`](#структурированные-данные-a2a). Для крупных файлов можно включить [выдачу ссылки](#защищённые-ссылки-a2a). Служебные метаданные и путь тома остаются локальными. Клиент Spore сохраняет файл как [собственную версию](#версии-артефактов-a2a).

**Отбор файлов.** Инструмент доступен владельцу входящей задачи A2A. Выбор ограничен результатами этой задачи. Входы и результаты других задач недоступны. Имена с разделителями пути и имя `answer.txt` запрещены. Суммарный размер выбранных файлов до кодирования ограничен `max_artifact_size`. При превышении инструмент возвращает `STORAGE_LIMIT`. Ограничения на тип или имя дают `A2A_UNSUPPORTED_PART`.

**Согласование формата.** Карточка объявляет `text/plain` и дополнительные типы из `artifact_output_modes` в `defaultOutputModes`. Клиент может сузить список через `params.configuration.acceptedOutputModes`, например `["text/plain","application/json"]`. Серверу нужна поддержка текста. Непустой список без `text/plain`, `text/*` или `*/*` даёт `-32005`. Если разрешённых типов файлов не осталось, модель не получает `artifact_publish`. При выдаче через другой маршрут учитываются и первоначальные ограничения задачи, и настройки этого маршрута.

**Повторное чтение.** Для `GetTask`, повторного `SendMessage` и SSE действуют одинаковые правила выбора. Для выдачи после перезапуска включите [журнал задач](#журнал-незавершённых-вызовов) и [сохранение индекса версий](#восстановление-артефактов-после-перезапуска). Публикация не закрепляет файл. Удалённая версия пропускается без подстановки другой. При ошибке чтения или несовпадении контрольной суммы во время формирования ответа JSON-RPC сервер возвращает `-32603`. Удаление файла на сервере не отзывает уже выданные копии.

#### Защищённые ссылки A2A

Чтобы выдавать крупные файлы отдельно от JSON-RPC и SSE, задайте `artifact_inline_size` в [публикации агента](#публикация-результатов-по-a2a). Например, для JSON-отчётов объёмом свыше 1 МиБ добавьте в `[[agent.expose]]` две настройки.

```toml
artifact_output_modes = ["application/json"]
artifact_inline_size = "1MiB"
```

Порог относится к размеру каждой выбранной через `artifact_publish` версии до кодирования. При точном совпадении с порогом содержимое остаётся в ответе. Ноль включает ссылки для всех непустых файлов. Без настройки сервер передаёт содержимое в ответе. Итоговый текст `answer.txt` всегда остаётся в ответе.

- Сервер указывает `filename`, `mediaType` и [`url`](https://a2a-protocol.org/latest/specification/#67-file-exchange-upload-and-download) на конкретную опубликованную версию. Адрес берётся из настроек публикации. За обратным прокси укажите `public_url` и разрешите на пути RPC методы `POST` и `GET` с передачей строки запроса. Исключите параметры ссылки из журналов прокси.
- Для получения файла выполните `GET` по ссылке с заголовком `Authorization: Bearer <token>` инициатора задачи. Нужны право `view` и доступ к исходной задаче. Отсутствие действительного токена даёт HTTP 401, отсутствие `view` даёт 403. Чужая задача, устаревшая ссылка и удалённая версия дают 404. При ошибке чтения или проверки SHA-256 сервер возвращает 500.
- Ссылка действует пять минут с момента выдачи в рамках одной публикации. Повторный `GetTask` в этот период возвращает ту же ссылку без продления срока. После истечения срока или перезапуска запросите `GetTask` заново. Для этого задача и версия должны оставаться доступными.
- Клиент Spore автоматически скачивает результат через HTTP-клиент агента, только если ссылка имеет формат Spore и совпадают схема, хост, порт, путь RPC, `taskId` и `artifactId`. Редиректы и сторонние хранилища не поддерживаются. Входные ссылки в `SendMessage` сервер не загружает.
- Сумма скачанных по ссылкам байтов ограничена `maxArtifactBytes` задачи. Для каждого ответа действует также `max_response_size` HTTP-клиента. Spore проверяет HTTP-статус и MIME-тип. При ошибке скачивания клиент отклоняет весь набор результатов. После успеха читайте локальную копию через `task.artifacts`, как для встроенных данных. Ссылка не включается в журнал задачи.
- Передача отдельным запросом уменьшает размер сообщения. Сервер и клиент всё ещё буферизуют файл целиком. Лимиты размера артефактов и хранилища сохраняются.

### Хуки делегирования

В `[agent.hooks]` владельца можно указать проверки и наблюдателей передачи. Для `[agent.task_hooks]` эти привязки недоступны.

```toml
[agent.hooks]
before_delegate = [{ module = "policy", handler = "checkDelegate" }]
after_delegate  = [{ module = "policy", handler = "reportDelegate", capabilities = ["console"] }]
```

```js
export function checkDelegate(event) {
    if (event.target.id === "accountant") return event.allow();
    return event.deny("Нужен бухгалтер");
}

export function reportDelegate(event) {
    console.log(event.task.id, event.target.id, event.outcome);
}
```

После приёма в очередь при первом переходе в `working` runtime один раз вызывает `beforeDelegate` владельца. Снимок содержит `agent.id` владельца, `task.id` и `target.id` исполнителя. Текст поручения в него не входит. При запрете, исключении, таймауте или неверном решении задача получает `failed` с кодом `DELEGATE_ACCESS_DENIED` до `beforeRun` и первого запроса модели.

`afterDelegate` сообщает исход передачи. При успехе он получает `outcome = "success"` и `result.executorId`, при отказе — `denied` и код ошибки. Отмена во время проверки ставит уведомление `canceled` с кодом `DELEGATE_CANCELLED` в очередь. После успешной передачи выполняются [хуки запуска задачи](#хуки-запуска-задачи) у исполнителя. Итог работы доступен через `task.wait()` и журнал.

### Управление задачей

`agent.run(task)` синхронно проверяет зарегистрированную задачу владельца и возвращает тот же объект. При приёме runtime назначает `executorId` и меняет `created` на `submitted`. При отказе очереди проверяйте `task.status` и `task.error.code`. Повторный запуск отклоняется с `TASK_INVALID_STATE`. Параметры из `build()` нужно сначала зарегистрировать через `create()`.

При наличии свободного места [нативный цикл](../crates/agent/src/registry/runner.rs) переводит задачу в `working`, собирает запрос и вызывает модель. **Запуск задачи может расходовать квоту провайдера и вызывать инструменты.** Цикл обрабатывает вызовы последовательно, передаёт результаты модели и повторяет шаг до итогового ответа или остановки. Подписка на события необязательна.

```js
const agent = Agent.get("stock_assistant");
const task = agent.tasks.create(Task.builder()
    .setMessage("Проверь остаток A-17 через check_stock.")
    .build());
agent.run(task);
await task.wait();
if (task.status === "completed") console.log(task.result.message.content);
else console.log(task.status, task.error?.code);
```

`modelStart` и `usage` связаны через `requestId`. Событие `usage` содержит `modelId`, длительность попытки `durationMs` и расход токенов. Если провайдер не сообщил расход, в том числе при ошибке или отмене, неизвестные счётчики равны `null`, а `incomplete` равно `true`. После восстановления прерванной попытки из журнала её `durationMs` равно `null`. События `toolCall` и `toolResult` содержат также `callId` runtime и `toolCallId` модели. При `stream = true` в секции модели агент передаёт фрагменты текста живым подписчикам через [события задачи](#события-задачи). [Пример с конфигурацией и кодом](../examples/project/llm/README.md#агентский-цикл) проверяет остаток A-17 через обработчик `checkStock`. [Сквозной тест](../crates/server/tests/chat.rs) запускает его на локальном HTTP-сервере.

Исключение JS-обработчика возвращается модели в `toolResult` как `{"error":{"code":"TOOL_EXECUTION_FAILED"}}` без текста исключения. Если выполнение уже началось и исход неизвестен, в журнале появляется `toolResultUnknown` с именем инструмента, идентификаторами вызова и номером попытки. Аргументы в этом событии не дублируются. Автоматического повтора нет. При таймауте инструмента во время исполнения или невозможности представить ответ в JSON задача завершается с `UNKNOWN_TOOL_RESULT`. При отмене задачи сохраняется статус `canceled`, при исчерпании бюджета — код соответствующего лимита. Отмена в очереди до начала исполнения не создаёт `toolResultUnknown`.

Пример управления задачей до начала исполнения при наличии права `manage`

```js
const agent = Agent.get("stock_assistant");
const task = agent.tasks.create(Task.builder().setMessage("Проверь остаток.").build());
agent.run(task);
await task.pause();
console.log((await task.wait()).status); // paused
await task.resume();
console.log(task.status); // submitted
await task.cancel();
```

| Операция | Право в `strict` | Действие |
|---|---|---|
| `agent.run(task)` | `run` | Принимает задачу один раз. Время первого фактического запуска хранится в `startedAt`. |
| `await task.pause()` | `manage` | Переводит принятую задачу в `paused`. Во время исполнения ждёт безопасной точки между шагами. |
| `await task.resume()` | `manage` | Возвращает задачу из `paused` в `submitted` без новой реплики. |
| `await task.send({message, callId})` | `send` | Только из `inputRequired`. Принимает текстовый ответ и возвращает задачу в `submitted`. Поле `callId` необязательно. |
| `await approval.approve()`, `await approval.reject(reason)` | `approve` | [Решение по одному вызову](#подтверждение-вызова-инструмента) из `approvalRequired`. |
| `await task.cancel()` | `manage` | Инициирует отмену задачи и её незавершённых потомков. Для [удалённой задачи](#отмена-удалённой-задачи) проверьте `cancelStatus`. Уже принятый конечный статус сохраняется. |

Переходы `working`, `inputRequired`, `approvalRequired` и `expired` проверяются через [внутренние команды реестра](../crates/agent/src/registry/events.rs). JS не может задавать их напрямую. Для сохранения контрольных точек включите [журнал на Volume](#журнал-незавершённых-вызовов).

### Журнал незавершённых вызовов

Именованный агент может сохранять на Volume или в [SurrealDB](#журнал-в-surrealdb) регистрацию задач, очередь, вызовы инструментов, ожидание ввода, подтверждения и паузы. У владельца задачи задайте ровно одно поле в `[agent.recovery]`, `volume` или `database`. Без этой секции `[runtime.database]` позволяет восстановить [очередь до первого старта](ai/memory.md#восстановление-очереди-до-первого-старта), [ожидания начатых задач](ai/memory.md#восстановление-начатой-задачи) и [связи с потомками](ai/memory.md#восстановление-дерева-задач).

```toml
[[volume]]
id = "journal"
path = "./private/agent-journal"

[[agent]]
id = "stock_assistant"
model = "chat"
instruction = "Проверяй остатки."
tools = ["check_stock", "request_input"]

[agent.recovery]
volume = "journal"
```

Для совместимой задачи Spore дожидается подтверждения записи до возврата из `tasks.create()` или `task.subtasks.create()`. При ошибке записи метод выбрасывает `RECOVERY_WRITE_FAILED`. Runtime убирает из реестра задачу и созданный для неё контекст. Если вы передали существующий контекст через `ctx.tasks.create()`, он сохраняется. Для инициатора из группы инстансов нужен `max = 1`, чтобы восстановить доступ по ID группы. При отсутствии стабильного инициатора операция блокируется с `RECOVERY_INITIATOR_UNSUPPORTED`.

При постановке в очередь Spore сохраняет порядковый номер задачи. Для входящего A2A эта запись сразу включает `messageId`. Runtime обновляет запись при переходе в ожидание или на паузу. Перед вызовом инструмента, после всех проверок и подтверждения, runtime записывает отметку о начале исполнения. Ошибка записи блокирует исполнение с `RECOVERY_WRITE_FAILED`.

После вызова Spore атомарно заменяет запись контрольной точкой. При перезапуске задача сохраняет исходные ID задачи и контекста. По ним её можно прочитать через `agent.tasks.get(id)` и `agent.contexts.get(id)`. До [очистки журнала](#очистка-журнала-задач) повтор входящего сообщения A2A с тем же `messageId` и инициатором находит ту же задачу. Если при первой попытке очередь отклонила задачу, повтор возвращает исходный `TASK_STATE_REJECTED` даже после освобождения очереди. Для новой попытки нужен новый `messageId`.

При настроенной `[runtime.database]` Spore [сохраняет вызов инструмента](ai/memory.md#вызовы-инструментов) перед отправкой и отдельно записывает результат. После перезапуска задача с проверенной историей продолжает работу с сохранённого результата. Если известен только факт возможной отправки, задача завершается с `UNKNOWN_TOOL_RESULT`. При неполной или скрытой истории автоматическое продолжение заблокировано.

Если Spore исчерпал попытки подтвердить запись вызова или результата, `wait()` завершается с локальным статусом `failed` и кодом `DATABASE_OUTCOME_UNKNOWN`. Если потеряно подтверждение записи ошибки, сохраняется исходная ошибка задачи. [Фоновая сверка](ai/memory.md#сверка-ошибки-после-восстановления-связи) работает до остановки процесса. До её завершения статус в SurrealDB может отличаться от локального.

**Приоритет системной БД.** Для задач, зарегистрированных через `[runtime.database]`, Spore [сверяет журнал с SurrealDB](ai/memory.md#выбор-источника-восстановления). Это касается и повторного `build()`. Если задача завершена или удалена, старая копия тома не запустит её заново. Отключение системной БД также не переводит такие задачи на восстановление из одного журнала.

Если права или версия агента изменились и продолжить задачу нельзя, сохраняется последний подтверждённый статус. Это же правило действует при расхождении служебных записей БД и отсутствии безопасной точки продолжения. С правом `view` можно прочитать архив. Команды, которым нужна исполняемая задача, включая `wait()` и `send()`, возвращают `TASK_NOT_FOUND`. После исправления причины Spore повторит проверку при следующем запуске.

Для задач, которые хранятся только в журнале, действуют следующие правила.

| Последняя запись в журнале | Поведение при запуске |
|---|---|
| `created` | Задача доступна в реестре без исполнителя. Для запуска вызовите `agent.run(task)`. |
| `submitted` до первого шага | Задача возвращается в очередь с исходным порядковым номером. Повторный `run()` не нужен. Пауза самого агента после перезапуска снимается. |
| Родитель получил ответ модели и ждёт делегированных потомков | Статус остаётся `working`. Родитель освобождает слот и после завершения потомков публикует сохранённый ответ без новой генерации. |
| Вопрос подзадачи передан корневой задаче | Используйте `root.send({message, callId})`. Вопрос сохраняет `sourceTaskId` и срок. Ответ получает только его источник. |
| `paused` | Задача остаётся на паузе, даже если первый шаг ещё не начался. Для продолжения вызовите `await task.resume()`. |
| `inputRequired` | Сохраняются вопрос, `callId` и исходный `expiresAt`. При истечении срока задача переходит в `expired` с кодом `TASK_EXPIRED`. |
| `approvalRequired` | Решение доступно через `task.approvals`. Просроченный запрос получает `approvalExpired`. Цикл передаёт модели отказ и пропускает обработчик. |
| Ответ или решение принято до остановки | Задача возвращается в очередь. Цикл заканчивает текущий шаг с оставшимися вызовами. Для одобренного вызова используются исходные аргументы и `callId`. Права и схема проверяются снова. |
| Инструмент мог получить вызов, результат не записан | Задача получает `failed`, код `UNKNOWN_TOOL_RESULT` и событие `toolResultUnknown`. Сверьте `callId` с журналом исполнителя перед ручным повтором. |
| Все инструменты шага вернули результаты, продолжение безопасно | Runtime ставит задачу в очередь и передаёт модели сохранённую историю с результатами. Исполненные вызовы не повторяются. |
| Прерван запрос к модели, включая первый | Генерация начинается заново с новым `requestId`. Прерванная попытка уже расходует шаг. Лимиты задачи, учтённые токены, число вызовов и активное время до контрольной точки сохраняются. Простой процесса в бюджет времени не входит. |
| Сохранён `final` | Доступны статус `completed`, результат и события. Запуска модели или инструментов нет. |
| `failed`, `rejected` или `expired` | Доступны исходный статус, `finishedAt`, события и `task.error` с классом JS и цепочкой причин. Задача остаётся завершённой, события `error` и `status` не дублируются. |
| `canceled` | Задача остаётся отменённой. Открытое подтверждение также отменено. |
| Сохранён результат, но нет безопасной точки продолжения | Задача получает `failed` с кодом `RECOVERY_FAILED`. Это также относится к предкам прерванной подзадачи без собственной контрольной точки. |

**Локальное делегирование.** Включите `[agent.recovery]` у владельца дерева. У исполнителя отдельная настройка журнала не требуется. После перезапуска `task.parent` и `task.subtasks` снова связывают записи владельца. Подзадача возвращается к прежнему исполнителю с учётом унаследованных ограничений. Общие расходы токенов и активного времени берутся из последних сохранённых счётчиков дерева.

При делегировании именованному агенту Spore заново проверяет конфигурацию обоих агентов, наличие цели в `[[agent.agents]]`, доступ к делегированию, запуску, модели и инструментам. Если права отозваны или конфигурация исполнителя несовместима, подзадача завершается с `RECOVERY_FAILED`. Возврат прав при следующем запуске не перезапускает её. Родитель может продолжить работу. Если у потомка неизвестен исход вызова или отсутствует запись ожидаемой подзадачи, его незавершённые предки также не запускаются.

**Делегирование субагенту.** Если именованный владелец создал исполнителя через `const child = owner.fork(options)` и передал ему свою задачу через `task.delegate(child)`, журнал хранит ID исполнителя, модель, список инструментов и переопределённую инструкцию. Учитывайте это при настройке доступа к тому.

После перезапуска получите исполнителя через `owner.children.get(task.executorId)`. Все его продолжающиеся задачи используют один экземпляр и занимают одно место в `runtime.max_temporary_agents`. Spore повторно проверяет права `fork` и `delegate` на родителе, разрешения на запуск, модель и инструменты. Если восстановление запрещено или свободных мест нет, задача завершается с `RECOVERY_FAILED`. Для завершённых задач сохраняется `executorId`. Сама история не создаёт субагента заново.

**Собственные задачи субагента.** Для `child.run(child.tasks.create(request))` используется хранилище из `[agent.recovery]` именованного предка. Это работает и для нескольких вложенных `fork()` одного инициатора. Контексты и задачи остаются в реестре того агента, у которого их создали. При запуске Spore проверяет всю цепочку и наличие свободных мест для недостающих агентов. Для собственных задач право `delegate` не требуется.

Если до остановки вы сохранили ID обоих субагентов и задачи, после перезапуска можно продолжить работу с тем же контекстом.

```js
const parent = Agent.get("stock_assistant");
const child = parent.children.get(childId);
const worker = child.children.get(workerId);
const task = worker.tasks.get(taskId);
const context = worker.contexts.get(task.contextId);
if (task.status === "paused") await task.resume();
```

Spore создаёт субагента при перезапуске, если он или его потомок нужен для продолжения хотя бы одной задачи. В его реестре будут видны и сохранённые завершённые задачи. При нехватке мест задача получает `RECOVERY_FAILED`, а свободные места остаются доступными для других цепочек. Если две записи приписывают один ID разным родителям, инициаторам или конфигурациям субагента, запуск прерывается до загрузки задач.

**Условия продолжения.** Поддерживаются локальные именованные агенты и их субагенты со встроенными, локальными и [внешними инструментами MCP](#mcp-при-восстановлении). Нужны прежняя конфигурация модели, инструкции, окна, схем и лимитов, доступный инициатор с правами `view` и `run` и действующие права на модель и инструменты. Содержимое исходников JS не сверяется. Для [самостоятельного агента и его потомков](#восстановление-агента-из-билдера) задайте `setRecoveryVolume()` или `setRecoveryDatabase()` и повторите сборку после перезапуска. Для исходящего A2A действуют [правила перезапуска клиента](#перезапуск-клиента-a2a). Автоматическое продолжение отключено для задач с локальными ссылками из `setArtifacts()` или вызовами с `sensitive = true`. Если настроен агент для автоматического ответа на вопросы, сохранение регистрации, очереди, ожиданий и пауз отключено. Ожидания и паузы также не сохраняются при наличии чувствительных вызовов в оставшейся части ответа модели.

Время простоя входит в срок ответа и подтверждения. Ожидающие задачи освобождают слот исполнения и сохраняют порядок подачи в последовательном контексте. Штатная остановка runtime сохраняет контрольную точку. Явная отмена задачи остаётся отменой. Если инициирующий инстанс может завершить работу до остановки runtime, используйте `Task.builder().setDetached(true)` при создании задачи.

#### MCP при восстановлении

При загрузке журнала Spore сверяет имя удалённого инструмента, версию протокола, локальное описание, настройки подтверждения и хуков. Для [Streamable HTTP](#внешний-инструмент-mcp) проверяются итоговый URL и имя HTTP-клиента, для [stdio](#mcp-через-stdio) — рабочий каталог, команда и аргументы. При несовпадении задача завершается с `RECOVERY_FAILED` до обращения к серверу. Содержимое исполняемого файла и заголовки клиента в проверку не входят.

Ожидание подтверждения и чтение истории не открывают соединение. Когда цикл продолжает шаг, Spore получает описания доступных задаче инструментов через `tools/list` или из кеша текущего запуска. Для инструментов, которые уже были доступны модели, сверяются описание с учётом локального переопределения, `inputSchema` и `outputSchema`. При изменении контракта задача завершается с `RECOVERY_FAILED` до следующего `tools/call`, даже если пользователь уже одобрил вызов.

Для сверки Spore хранит контрольные суммы. Аргументы и результаты обычных вызовов могут попасть в историю задачи. Для конфиденциальных данных используйте `annotations.sensitive = true` с учётом ограничений продолжения.

Сохранённый результат повторно используется с исходным `callId`. Этот ID остаётся внутри Spore. Если сервер мог получить вызов, но результат неизвестен, задача получает `UNKNOWN_TOOL_RESULT`. Автоматического повтора нет. При перезапуске процесс stdio запускается заново по необходимости, его внутреннее состояние Spore не восстанавливает.

#### Хуки при восстановлении

Spore сверяет привязки из `[tool.hooks]`, `[agent.hooks]` и выбранные через `Task.builder()` обработчики из `[agent.task_hooks]`. Учитываются порядок вызовов, точка вызова, имена модуля и экспорта, возможности и лимиты JS, фоновый режим. Журнал хранит контрольные суммы привязок. Обработчики загружаются из текущего проекта с актуальными правами. Если обязательная привязка исчезла или изменилась, незавершённая задача получает `RECOVERY_FAILED`. Изменения тела JS-функции под тем же именем не обнаруживаются.

| Хуки | Что происходит после перезапуска |
|---|---|
| `beforeDelegate`, `afterDelegate`, `beforeRun`, `afterRun` | Для задачи до первого запуска выполняется обычная цепочка. Если задача уже начала работу, принятая передача и проверка запуска не повторяются. Итоговый `afterRun` получает статус и общий расход за всё время работы. |
| `beforeStep`, `afterStep`, `beforeModel`, `afterModel` | При продолжении после вопроса или подтверждения завершается исходный шаг с прежним `requestId`. Следующий запрос модели проходит свои проверки. |
| `beforeTool`, `afterTool` | После ожидания подтверждения проверки уже пройдены. При прежних привязках Spore использует исходный `callId`, сверяет аргументы и проверяет текущие права. Наблюдатели получают исход вызова в порядке задачи, агента и инструмента. |
| `onPause`, `onResume`, `onCancel` | Обработчики получают только новые переходы. Для делегированной задачи сохраняется привязка к исполнителю. |

Если остановка прервала цепочку проверок до следующей контрольной точки, задача получает `RECOVERY_FAILED`. Уже отправленные уведомления из истории не воспроизводятся. Доставка уведомления при сбое процесса не гарантируется.

Для `request_input` восстанавливается ожидание ответа пользователя. Если ответ уже записан через `task.send()`, а исполнитель ещё на паузе, после запуска он передаст ответ в `afterTool` с исходным `callId`. При отказе в подтверждении или истечении его срока инструмент не запускается. Наблюдатели получают `outcome: "denied"`.

Если проверка предложила [готовый ответ](#готовый-ответ-из-beforetool), в журнале ожидания сохраняется только отметка о его наличии. Перезапуск во время ожидания подтверждения или после одобрения до использования ответа завершает задачу с `RECOVERY_FAILED`. Spore не подменяет потерянный ответ вызовом инструмента.

**Жизненный цикл агента.** Каждый запуск runtime создаёт новые экземпляры агентов. Для них снова действуют [хуки запуска и освобождения](#хуки-жизненного-цикла-агента). Сохранённый ID позволяет найти прежние задачи. Проверки допуска выполняются заново, поэтому учитывайте повторные запуски при записи данных из обработчиков.

- Для агента из конфигурации отказ `beforeStart` останавливает запуск проекта с `AGENT_START_DENIED`. При этом Spore сохраняет контрольные точки и не отправляет `onCancel` за приостановленные задачи.
- Для `Agent.builder().from(source)` проверки начинаются после успешного `build()`. Пока владелец не готов, его делегированные задачи остаются в очереди. Исполнитель может принимать работу других владельцев.
- Вложенные субагенты проходят проверки от родителя к потомкам. После готовности родителя выполняются `beforeFork` и `afterFork`, затем `beforeStart` и `afterReady` субагента. Все задачи одного субагента ждут одну общую проверку. До разрешения `beforeFork` субагент скрыт из `parent.children`.
- Если создание субагента запрещено, Spore освобождает места всей отклонённой ветви. Незавершённые задачи этой ветви получают `rejected` с кодом `FORK_ACCESS_DENIED`. При отказе `beforeStart` временного агента кодом будет `AGENT_START_DENIED`. В этом случае сам агент остаётся доступен для `dispose()`. Отклонение сохраняется в журнале.

История завершённых задач сама по себе не создаёт субагента и не запускает его хуки.

Пример ответа на вопрос после перезапуска при наличии прав `view` и `send`

```js
const task = Agent.get("stock_assistant").tasks.get(taskId);
if (task.status === "inputRequired") {
    const question = task.events.find({filter: e => e.type === "inputRequired"}).at(-1);
    await task.send({message: "Склад № 2", callId: question.data.callId});
}
```

**Хранение.** Контрольная точка может содержать входные сообщения с вложениями, метаданные, контекст модели, результаты и события задачи и её предков. Используйте закрытое хранилище с одним записывающим процессом. Чувствительные аргументы и ответы инструментов не включаются в контрольную точку модели. Публичные сообщения и финальный текст сохраняются. Для версий артефактов отдельно включите [сохранение индекса](#восстановление-артефактов-после-перезапуска).

Контрольные точки записываются синхронно. Входные данные могут попасть в журнал уже при создании задачи. Перед публикацией `final` runtime сохраняет итог вместе со статусом и журналом. При ошибке записи итог не публикуется. Если записать ошибку или отмену в журнал не удалось, runtime сообщает об этом в логе. При следующем запуске доступна только последняя успешно сохранённая запись. Повреждение записи блокирует восстановление. По умолчанию записи остаются в хранилище. Условия удаления задаются в [agent.tasks](#очистка-журнала-задач). На Volume Spore атомарно заменяет файл задачи в `recovery/`. При потере питания сохранность файла не гарантирована.

#### Журнал в SurrealDB

Пример с [внешней базой](ai/database.md) для агента с моделью `chat`.

```toml
[[database]]
id = "history"
mode = "external"
endpoint = "ws://127.0.0.1:8000"
namespace = "spore"
database = "agent_history"
username = "${SPORE_HISTORY_USER}"
password = "${SPORE_HISTORY_PASSWORD}"

[[agent]]
id = "stock_assistant"
model = "chat"
instruction = "Проверяй остатки."

[agent.recovery]
database = "history"
```

Выделите для журнала отдельную базу. Учётной записи Spore нужны права на создание таблицы `spore_agent_checkpoint`, чтение, изменение и удаление записей. В тесте используется пользователь базы с ролью `EDITOR`. Для запуска именованного агента модулю не требуется прямой доступ к базе.

Spore открывает отдельную сессию для журнала. Переключение базы в JS на неё не влияет. Ключ записи совпадает с относительным путём файла на томе, поле `payload` содержит байты той же контрольной точки. Без `[runtime.database]` история каждого владельца загружается одним запросом и должна помещаться в память. С системной БД Spore сначала сверяет ключи журнала с `agent_task`. Для завершённых задач и задач, восстанавливаемых из системных записей, содержимое снимков не загружается. Для [отдельных прерванных операций](ai/memory.md#выбор-источника-восстановления) и задач, которые хранились только в журнале, Spore читает выбранные снимки. Подключённый журнал должен оставаться доступным. Методы коллекций остаются синхронными. При записи поток runtime ждёт ответа БД, поэтому задержка соединения влияет и на другие задачи.

Смена хранилища не переносит историю. Содержимое артефактов и их постоянный индекс по-прежнему требуют [отдельной настройки тома](#восстановление-артефактов-после-перезапуска).

#### Очистка журнала задач

Задайте срок хранения или число завершённых задач в секции конкретного агента. Оба параметра необязательны. Без них автоматическая очистка выключена.

```toml
[agent.tasks]
ttl = "24h"
max_count = 1000
```

- `ttl` принимает положительную длительность с единицей `ms`, `s`, `m`, `h` или `d`. Срок идёт с момента завершения последней задачи в дереве и включает простой проекта.
- `max_count` принимает положительное целое число. Spore оставляет самые недавно завершённые деревья, считая каждую задачу и подзадачу. Если лимит проходит внутри дерева, оно сохраняется целиком. Например, при `max_count = 1` последняя задача с двумя подзадачами занимает три места. При одинаковом времени завершения порядок задают время создания и ID корня.
- Пока хотя бы одна задача дерева не завершена, всё дерево защищено и не расходует этот лимит. Это касается и черновиков `created`, пауз, ожиданий ввода и подтверждения.
- Лимит общий для всех контекстов и инициаторов одного владельца. При делегировании учитывается владелец задачи. Агенты, созданные через `fork()` и `Agent.builder().from(source)`, наследуют настройки и получают отдельные счётчики.

Проверка выполняется при восстановлении реестра, в том числе при повторном `build()`, и затем примерно раз в секунду. При совместном использовании ограничений первыми исключаются просроченные деревья. Изменённые настройки при запуске применяются и к старым записям.

После очистки задача исчезает из коллекций и из истории, которую получат следующие задачи. Уже выданные JS-ссылки и подготовленные снимки диалога могут оставаться в памяти. Очистка сохраняет контекст и [версии артефактов](#удаление-и-хранение-версий). После перезапуска пустой контекст доступен из системной БД или из сохранённого индекса артефактов.

В системной БД Spore откладывает очистку, пока история нужна открытой задаче для восстановления диалога, выполняется вызов или идёт извлечение знаний. Весь набор задач одного дерева, его события и завершённые служебные операции удаляются одной транзакцией. Сохранённые знания и счётчики контекста остаются. Входной файл можно использовать и после удаления создавшей его задачи.

Правила действуют и без постоянного хранилища. При включённом журнале Spore удаляет записи от потомков к корню. Удаление записей прежнего журнала и транзакция системной БД выполняются раздельно. При ошибке Spore записывает предупреждение, оставляет дерево в текущем реестре и повторяет очистку при следующей проверке.

Для входящего A2A вместо журнала корневой задачи остаётся запись с владельцем, инициатором, ID задачи и принятыми `messageId` без текста сообщений и результатов. Повтор с тем же идентификатором вернёт `Task not found` (`-32001`), в том числе после перезапуска с журналом. Для нового задания используйте новый `messageId`. Служебные записи защиты от повторов хранятся без срока и в `max_count` не входят.

### Входные артефакты задачи

Через `setArtifacts()` можно передать локальной задаче конкретные версии только для чтения. Например, у родительской задачи `parent` уже опубликован отчёт. Родитель может делегировать задачу агенту `reviewer`, а задаче и исполнителю доступны `artifact_list` и `artifact_read`.

```js
const report = parent.artifacts.get("report.json");
const review = parent.subtasks.create(
    Task.builder()
        .setMessage("Найди отчёт через artifact_list, прочитай его и проверь суммы.")
        .setArtifacts([report])
        .build()
);
review.delegate(reviewer);
await review.wait();
```

- `artifact_list` сначала выдаёт входные версии в порядке передачи, затем результаты в порядке публикации. Элемент списка можно целиком передать в `artifact_read`, `artifact_info` или [`context.readArtifact()`](#чтение-артефакта-из-локального-инструмента). Например, `{"artifact":"report.json","version":0,"input":true}` выбирает вход. Без `input: true` поиск идёт среди результатов, даже если имя и номер совпадают.
- При настроенной `[runtime.database]` реестр сохраняет [ссылки на версии](ai/memory.md#публикация-и-восстановление-входных-версий). После перезапуска он проверяет доступ к источнику, точный номер версии, ID, размер и SHA-256 файла. Для входа достаточно именованного тома, даже без `persist = true`. С временным томом или при подмене ссылки задача остаётся в архиве. Для [чтения коллекции](#восстановление-артефактов-после-перезапуска) из системной БД также достаточно именованного тома.
- Для каждой пары имени и номера допускается только один вход. Повтор, поддельный объект или строка с ID приводят к `TypeError`. При выборе и регистрации проверяются право `view` на источник и доступность версии. Если её успели удалить, `tasks.create()` возвращает ошибку `ARTIFACT_DELETED` без регистрации задачи.
- С момента регистрации до конечного статуса задачи версию нельзя удалить (`ARTIFACT_IN_USE`). Автоматическая очистка её пропускает. Новые версии у источника не меняют выбранную. Один лишь билдер или результат `build()` версию от удаления не защищает.
- Содержимое остаётся у источника. Входы не попадают в `task.artifacts`, не наследуются подзадачами и не добавляются в запрос модели автоматически. При чтении модель получает данные через обычный результат инструмента, который остаётся в журнале задачи.
- Для [отправки копий по A2A](#отправка-версий-по-a2a) явно укажите внешнего получателя вторым аргументом `setArtifacts()`. После отказа в делегировании созданную задачу можно запустить локально.

### Инструменты управления артефактами

Модель может публиковать версии, находить их в текущей задаче и запрашивать содержимое по частям. Укажите нужные имена в `tools` агента. Эти имена зарезервированы, объявление `[[tool]]` для них не требуется. В этом примере удаление требует подтверждения.

```toml
[[agent]]
id = "reporter"
model = "chat"
instruction = "Подготовь отчёт, сохрани его в report.json и верни ID версии."
tools = ["artifact_list", "artifact_info", "artifact_read", "artifact_create", "artifact_delete"]

[agent.approval]
destructive = true
```

| Инструмент | Пример аргументов | Результат |
|---|---|---|
| `artifact_create` | `{"artifact":"report.json","data":{"count":12}}` | Возвращает `id` и `version` новой версии в `task.artifacts`. Строка сохраняется как текст UTF-8, другое значение — как JSON. |
| `artifact_list` | `{"artifact":"report.json","offset":0,"limit":10}` | Возвращает `items` с полями `artifact` и `version`, для входов добавляет `input: true`. Поле `nextOffset` указывает на следующую страницу. |
| `artifact_info` | `{"artifact":"report.json","version":0}` | Возвращает `id`, `artifact`, `version`, `mimeType`, `size`, `createdAt`, `checksum`, `metadata` и `pinned`. |
| [`artifact_read`](#большие-результаты-инструментов-и-artifact_read) | `{"artifact":"report.json","version":0}` | Возвращает текст и байтовое смещение следующего фрагмента. |
| [`artifact_publish`](#публикация-результатов-по-a2a) | `{"artifact":"report.json","version":0}` | Выбирает версию из результатов задачи для передачи клиенту A2A при успешном завершении. |
| `artifact_delete` | `{"id":"f43b3a5a-1e9d-44da-aed4-a4c310b88287"}` | Удаляет одну свободную версию в текущем контексте. При успехе возвращает `deleted: true` и её `id`. |

Повторный `artifact_create` под тем же именем создаёт следующую версию. Нумерация общая для контекста, поэтому первая версия задачи может иметь номер больше нуля. Используйте номер из ответа. В `metadata.callId` сохраняется ID вызова Spore. Применяются [квоты, закрепление и очистка](#удаление-и-хранение-версий).

Для первой страницы `artifact_list` достаточно `{}`. Необязательное поле `artifact` фильтрует по точному имени. Смещение отсчитывается в версиях после фильтрации, по умолчанию с нуля. Размер страницы — от 1 до 100, по умолчанию 20. При ограниченном бюджете модель может получить меньше записей. Для продолжения передайте `nextOffset` в `offset` с прежним фильтром. Значение `null` означает конец списка. Если одна запись или ответ `artifact_info` не помещается, модель получает `TOOL_RESULT_TOO_LARGE`. Вспомогательный артефакт при этом не создаётся.

**Границы доступа.** Список, метаданные и чтение ограничены результатами текущей задачи и её [явными входами](#входные-артефакты-задачи). Агент-владелец может удалить версию из предыдущей задачи или самого контекста, только если ему передали её точный UUID. Версия из другого контекста даёт `ARTIFACT_NOT_FOUND`, занятая версия или результат открытой задачи — `ARTIFACT_IN_USE`. Закрепление защищает от автоматической очистки. Делегированный исполнитель не получает `artifact_delete`.

В режиме `strict` агенту-исполнителю и инициатору нужны `view` и `call` на каждый выбранный инструмент. Для публикации дополнительно нужны `view` и `emit` на агента-владельца, для удаления — `view` и `delete`. Spore отбирает схемы перед запросом модели и повторяет проверку перед исполнением. Политика `read_only = true` исключает создание, публикацию и удаление. При `allow_open_world = false` инструмент `artifact_publish` недоступен. Параметр `allow_destructive = false` исключает удаление и разрешает создание при наличии остальных прав.

### Большие результаты инструментов и artifact_read

Если результат инструмента превышает `max_tool_result_size`, агентский цикл сохраняет оригинал в `task.artifacts`. При стратегии `truncate` Spore также учитывает, сколько байтов поместится в окно модели после исключения необязательной истории. Для остальных вызовов того же шага остаётся место под короткие ответы. При стратегии `error` действует лимит байтов, а переполнение окна по-прежнему завершает задачу с `CONTEXT_OVERFLOW`.

Строка сохраняется в UTF-8 как `text/plain`, остальные значения — как `application/json`. В `metadata.callId` записывается ID вызова Spore. Модель получает ответ с прежним `tool_call_id`. В этом ответе и в `toolResult.data.result` вместо большого значения будет объект со ссылкой на версию. Вот пример для JSON размером 5 МиБ.

```json
{"truncated":true,"artifact":"tool-call-7.json","version":0,"size":5242880,"preview":"[{\"sku\":\"A-17\""}
```

`size` — размер оригинала в байтах. `preview` содержит начало текста и может обрываться внутри JSON. Для чтения из JS используются обычные [методы артефакта](#создание-и-версии-артефактов).

```js
for (const event of task.events.find({filter: e => e.type === "toolResult"})) {
    const ref = event.data.result;
    if (!ref?.truncated) continue;
    const original = task.artifacts.get(ref.artifact, {version: ref.version});
    console.log(original.metadata.callId, await original.text());
}
```

Для чтения из модели явно добавьте встроенный инструмент `artifact_read`. В примере уже настроены модель `chat` и инструмент `query`.

```toml
[[agent]]
id = "analyst"
model = "chat"
instruction = "Если результат query сокращён, прочитай нужную часть через artifact_read."
tools = ["query", "artifact_read"]

[agent.limits]
max_tool_result_size = "16KiB"
```

В режиме `strict` инициатору и агенту нужны `view` и `call` на `artifact_read`. Внутри агентского цикла инструмент читает результаты текущей задачи и версии, явно переданные через [`setArtifacts()`](#входные-артефакты-задачи). Эти границы сохраняются при делегировании. Применяются `setTools()`, хуки, подтверждения и лимит вызовов. Имя зарезервировано, объявлять `[[tool]]` для него не нужно.

Пример аргументов модели и ответа для текста «Привет».

```json
{"artifact":"tool-call-8.txt","version":0,"offset":0,"length":6}
```

```json
{"text":"При","nextOffset":6}
```

Обязательны имя `artifact` и номер `version`. Смещение `offset` по умолчанию равно 0. Длина `length` — от 4 до 4096 байт, по умолчанию 4096. Ответ может быть короче с учётом границ UTF-8, лимита результата и окна модели. Продолжайте с `nextOffset`, пока он не станет `null`. При каждом чтении проверяется контрольная сумма всей версии.

- Несуществующая или чужая версия даёт `ARTIFACT_NOT_FOUND`, нетекстовый формат — `ARTIFACT_NOT_TEXT`, смещение за пределами файла или внутри символа — `TOOL_INVALID_ARGUMENTS`.
- Лимит размера ответа не меняет прямой вызов `Tool.get(id).call()`. Хук `afterTool` получает результат до сокращения с обычной проверкой `sensitive`.
- Оригинал учитывается в `max_artifact_size` и `max_storage_size`. При превышении квоты задача завершается с `STORAGE_LIMIT`, ссылка не публикуется.
- Слишком большой результат инструмента с `sensitive = true` не сохраняется. Модель получает `TOOL_RESULT_TOO_LARGE` без содержимого. Ответ самого `artifact_read` не создаёт ещё одну версию.

### Уточнение через request_input

Добавьте встроенную функцию `request_input` в список инструментов агента. Имя зарезервировано. Для неё не требуется секция `[[tool]]`, а прямой вызов через `Tool.get()` недоступен. Пример для настроенной модели `assistant` и режима доступа по умолчанию.

```toml
[[agent]]
id = "stock_assistant"
model = "assistant"
instruction = "Если склад неизвестен, уточни его через request_input."
tools = ["request_input"]

[agent.limits]
input_timeout = "60s"
```

В режиме `strict` агенту и инициатору нужны права `view` и `call` на инструмент `request_input`. Инициатору примера нужны также `view`, `run` и `send` на агента, самому агенту — `run` на модель. Ограничения `Task.builder().setTools()` действуют и на встроенный инструмент.

```js
const agent = Agent.get("stock_assistant");
const task = agent.tasks.create(Task.builder().setMessage("Уточни склад.").build());
agent.run(task);
await task.wait();
if (task.status === "inputRequired") {
    const questions = task.events.find({filter: e => e.type === "inputRequired"});
    const {question, options, callId} = questions.at(-1).data;
    console.log(question, options);
    await task.send({message: "Склад № 2", callId});
    await task.wait();
}
console.log(task.status);
```

Только вызов функции открывает вопрос. Данные события содержат `question`, необязательные `options`, `requestId`, `callId`, `toolCallId` и `expiresAt` в миллисекундах Unix. Варианты служат подсказками. Можно ответить строкой или массивом текстовых частей. Передавайте `callId` для защиты от запоздавшего ответа. Без него `send()` отвечает на текущий вопрос. Несовпадение ID или отсутствие открытого вопроса даёт `TASK_INVALID_STATE`.

Пока задача ждёт, слот свободен и её активное время не расходуется. Каждый вопрос получает собственный срок. При его истечении задача переходит в `expired` с кодом `TASK_EXPIRED`. После ответа runtime завершает оставшиеся вызовы того же шага в исходном порядке. Следующее ожидание может вернуть ещё один вопрос. [Сквозной тест](../crates/server/tests/tasks.rs) проверяет два вопроса в одном шаге.

### Уточнения от подзадач

При [локальном делегировании](#локальное-делегирование) через `subtask.delegate(target)` вопрос от `request_input` приходит к корневой задаче дерева. Для ответа используйте `root.send()` с правом `send` на владельца. Подтверждения инструментов остаются у исходной задачи.

В примере оба агента имеют доступ к `request_input`. Корень нужен для группировки работы. Для него запускать модель не требуется.

```js
const owner = Agent.get("coordinator");
const root = owner.tasks.create(Task.builder().setMessage("Проверь заказ").build());
const part = root.subtasks.create(Task.builder().setMessage("Уточни склад").build());
part.delegate(Agent.get("stock_assistant"));
await part.wait();

if (root.status === "inputRequired") {
    const event = root.events.find({filter: e => e.type === "inputRequired"}).at(-1);
    const {sourceTaskId, question, callId} = event.data;
    console.log(sourceTaskId, question);
    await root.send({message: "Склад № 2", callId});
    await part.wait();
}
```

- В `root.events` событие `inputRequired` содержит `sourceTaskId`, `sourceAgentId`, `question`, необязательные `options`, исходные `callId` и `expiresAt`. Ответ пользователя и результат инструмента сохраняются только в исходной подзадаче.
- При нескольких вопросах корень показывает их по очереди. Собственный открытый вопрос корня сохраняет приоритет. Передавайте `callId`, чтобы запоздавший ответ не попал в следующий вопрос. Неверный ID и прямой `part.send()` для перенаправленного вопроса дают `TASK_INVALID_STATE`.
- Во время генерации корень принимает вопрос на границе шага. При ожидании ввода место исполнителя свободно. После ответа корень возвращается в прежнее состояние или продолжает работу через очередь. Если корень ещё не запускали, после последнего вопроса он снова в `created`. В этом случае завершения работы ждите через `part.wait()`.
- Срок каждого вопроса отсчитывается с момента его появления у исполнителя. Отмена ветви и истечение срока снимают её вопрос. Следующий актуальный вопрос становится доступен у корня. Отмена корня останавливает всё дерево.
- У задачи без родителя и у подзадачи, запущенной напрямую через `agent.run()`, остаётся обычный ввод через её собственный `send()`.

[Маршрутизация вопросов](../crates/agent/src/registry/events/input.rs) · [Сквозные тесты](../crates/server/tests/tasks.rs)

### Автоматический ответ на уточнение

Задайте `[agent.input].handler` у владельца корневой задачи. Укажите другого агента из `[[agent.agents]]`, локального или [внешнего по A2A](#внешний-агент-по-a2a). Пример для настроенной модели `assistant` и режима доступа по умолчанию.

```toml
[[agent]]
id = "stock_assistant"
model = "assistant"
instruction = "Если склад неизвестен, уточни его через request_input."
tools = ["request_input"]

[[agent.agents]]
id = "dispatcher"

[agent.input]
handler = "dispatcher"

[[agent]]
id = "dispatcher"
model = "assistant"
instruction = 'Для отгрузки выбери склад № 2. Верни JSON {"action":"answer","message":"Склад № 2"}. Если ответить нельзя, верни {"action":"cancel"}.'
```

В режиме `strict` владельцу нужно разрешение `delegate` на `dispatcher`. Инициатору нужны `run` и `delegate` на владельца и `run` на обработчика. Действуют обычные [проверки делегирования](#локальное-делегирование) и доступа к моделям и инструментам.

На каждый открытый у корня вопрос runtime создаёт одну подзадачу в `root.subtasks` с общим бюджетом дерева. Это относится и к [перенаправленным вопросам](#уточнения-от-подзадач). Обработчик получает отдельное сообщение с JSON вида `{"question":"Какой склад?","options":["Склад № 1","Склад № 2"]}`. Поле `options` необязательно. История исходного диалога не копируется. Инструмент `request_input` недоступен локальному обработчику и его потомкам в этой ветви. Если внешний обработчик сам запросит ввод, Spore отклонит встречный вопрос и завершит исходную задачу с `INPUT_HANDLER_FAILED`.

| Результат обработчика | Что происходит с задачей, задавшей вопрос |
| --- | --- |
| `{"action":"answer","message":"Склад № 2"}` | Непустой текст поступает в исходный вызов по правилам `send()`. |
| `{"action":"cancel","reason":"Нет данных"}` | Задача переходит в `canceled` с кодом `INPUT_HANDLER_CANCELED`. Поле `reason` необязательно. |
| Ошибка делегирования, сбой обработчика, неверный JSON, лишние поля или пустой ответ | Задача переходит в `canceled` с кодом `INPUT_HANDLER_FAILED`. |

Код отмены доступен в `data.code` конечного события `status`. Полный ответ, включая причину отмены, остаётся в журнале подзадачи обработчика. При настроенной `[runtime.database]` её историю и расход можно прочитать после перезапуска. Реестр [возобновляет локального или внешнего обработчика](ai/memory.md#восстановление-обработчика-ввода) только для того события `inputRequired`, к которому привязана подзадача. При перенаправленном вопросе отменяется только исходная ветвь. Если вопрос задал сам корень, отменяется всё дерево.

Подписка для перехвата не нужна. `task.wait()` по-прежнему может завершиться на `inputRequired`. Пока вопрос открыт, можно ответить вручную через `root.send({message, callId})`. Runtime принимает первое решение и останавливает ненужную подзадачу. Время в очереди обработчика входит в исходный срок ответа. Если срок истёк, задача получает `expired`.

### Подтверждение вызова инструмента

По умолчанию агент вызывает доступный инструмент без подтверждения. Запросить решение можно четырьмя способами.

- Задайте `approval = "always"` в `[[tool]]` перед таблицами инструмента. Режимы `"default"` и `"never"` сами по себе не требуют решения. Другие требования остаются в силе.
- Включите [подтверждение по свойствам инструмента](#свойства-и-фильтрация-инструментов) в `[agent.approval]`. Достаточно совпадения одного включённого признака.
- Вызовите `Task.builder().setApproval("always")`. Требование распространяется на все вызовы задачи и подзадач, включая `request_input`.
- Верните `call.requestApproval("Уточните склад перед запросом")` из [проверки beforeTool](#проверка-перед-вызовом-инструмента). Остальные проверки продолжаются. Запрет любой проверки отменяет вызов до создания запроса. Для прямого `Tool.get(id).call(args)` без задачи обязательное подтверждение приводит к `TOOL_ACCESS_DENIED`.

Несколько требований дают один запрос на `callId`. Причины проверок объединяются в порядке вызова через перевод строки. Срок действует только на этот запрос. Значения по умолчанию можно явно указать в описании агента.

```toml
[agent.approval]
destructive = false
open_world = false
sensitive = false
expensive = false
timeout = "1h"
on_timeout = "reject"
```

Пример для агента с инструментом `check_stock`. Политика в примере разрешает только проверку конкретного артикула. В режиме `strict` инициатору нужны `view`, `run` и отдельное право `approve` на агента.

```js
const agent = Agent.get("stock_assistant");
const task = agent.tasks.create(Task.builder()
    .setMessage("Проверь остаток A-17.")
    .setApproval("always")
    .build());
agent.run(task);
while ((await task.wait()).status === "approvalRequired") {
    const [item] = task.approvals.find({filter: a => a.status === "pending"});
    if (item.tool === "check_stock" && item.arguments.sku === "A-17") {
        await item.approve();
    } else {
        await item.reject("Вызов вне разрешённого списка");
    }
}
console.log(task.status);
```

- `task.approvals.get(id)` возвращает запрос по ID, `find({filter})` — снимок списка. Объект содержит `id`, `taskId`, `callId`, `tool`, неизменяемые `arguments`, `reason`, `createdAt` и `expiresAt` в миллисекундах Unix. Поле `status` обновляется и принимает значения `pending`, `approved`, `rejected`, `expired` или `canceled`.
- В журнале появляются `approvalRequired` и одно из событий `approvalGranted`, `approvalRejected`, `approvalExpired`. Они связаны полями `approvalId` и `callId`. При отмене задачи открытый запрос закрывается вместе с ней. Повторное или запоздавшее решение даёт `TASK_INVALID_STATE`.
- Ожидание освобождает места агента и инструмента и приостанавливает отсчёт активного времени задачи. После одобрения runtime повторно проверяет права и соответствие аргументов. Шаг модели, проверки `beforeTool` и расход лимита вызовов не повторяются. Для `request_input` после одобрения открывается вопрос, если проверка ещё не предложила [готовый ответ](#готовый-ответ-из-beforetool).
- Отказ и истечение срока отклоняют вызов. Модель получает `TOOL_ACCESS_DENIED`. Текст отказа сохраняется в журнале только для инструментов без `sensitive = true`. Агент обрабатывает вызовы одного ответа последовательно. Каждый следующий вызов требует собственного решения, если к нему применимы правила подтверждения.
- С `[runtime.database]` запросы и решения доступны через `task.approvals` и после перезапуска. У архивной задачи можно прочитать статус запроса. Для принятия решения нужна активная задача в состоянии `approvalRequired`. Аргументы и причина [чувствительного вызова](#чувствительные-вызовы) доступны только через исходную задачу при наличии права `approve`. В БД эти данные не попадают. Без системной БД запросы и решения живут в памяти процесса или в [журнале на Volume](#журнал-незавершённых-вызовов) для совместимых задач.

[Сквозные тесты](../crates/server/tests/tasks.rs) · [Прямые вызовы](../crates/server/tests/tools.rs)

### Лимиты задачи

В секции `[agent.limits]` можно переопределить следующие значения по умолчанию.

```toml
[agent.limits]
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
```

```js
const agent = Agent.get("stock_assistant");
const task = agent.tasks.create(Task.builder()
    .setMessage("Проверь остаток.")
    .setLimits({maxSteps: 10, maxTokens: 8192, maxEvents: 100})
    .build());
console.log(task.limits.maxSteps, task.remaining.tokens); // 10 8192
```

Имена в JS записываются в camelCase. Принимаются целые числа от 0 до 4294967295. Для `maxSteps`, `timeoutMs` и `inputTimeoutMs` минимум равен 1, для `maxEvents` — 5. Подзадача наследует ограничения родителя. Попытка повысить потолок вызывает `AccessDeniedError` до регистрации задачи и диалога.

- `maxToolResultBytes` ограничивает размер содержимого одного ответа инструмента для модели. Минимум 128 байт, по умолчанию 1 МиБ. [Большие результаты](#большие-результаты-инструментов-и-artifact_read) доступны как артефакты.
- `maxArtifactBytes` ограничивает размер одной версии. `max_storage_size` задаётся только в конфигурации и учитывает содержимое версий, включая восстановленные, закреплённые и ожидающие публикации. Превышение даёт `STORAGE_LIMIT`. При делегировании результат записывается у владельца задачи.
- `task.limits` содержит действующие ограничения. В `task.remaining` доступны `steps`, `toolCalls`, `tokens` и `timeMs`. Доступный остаток токенов и времени учитывает бюджеты предков.
- `task.usage` содержит `steps`, `toolCalls` и собственную статистику токенов. `task.usage.tree` включает расход потомков. Для неизвестных значений `inputTokens`, `outputTokens` и `totalTokens` используется `null`. При неполной статистике провайдера `incomplete` становится `true`.
- Первые две записи журнала создаются при регистрации, ещё три места зарезервированы под завершение. На время исполнения локального инструмента резервируется дополнительное место для события об исходе вызова. Если следующая запись `task.emit()` не помещается, метод выбрасывает `AgentError` с кодом `STORAGE_LIMIT`. В журнал попадают `limitReached`, `error` и `status`. Задача получает статус `failed`, её незавершённые подзадачи отменяются.
- Регистрация, ожидание в очереди и пауза не расходуют активное время. [Бюджет исполнения](../crates/agent/src/registry/limits.rs) учитывает время обращения к модели и инструментам. При исчерпании `timeoutMs` выполнение останавливается с `TIME_LIMIT`. Таймаут `wait({timeout})` прекращает только ожидание вызывающего кода.

### События задачи

При регистрации в журнал попадают `status` со значением `created` и `message` с входной репликой. В режиме `strict` для примера нужны права `view`, `run`, `emit` и `manage` на агента.

```js
const agent = Agent.get("stock_assistant");
const task = agent.tasks.create(Task.builder().setMessage("Проверь остаток.").build());
const [start, input] = task.events.find();
const message = task.messages.get(input.data.message.id);
console.log(message.content);

const stream = task.events.subscribe({after: start.id});
task.emit("progress", {percent: 45});
await task.cancel();
for await (const event of stream) {
    console.log(event.type); // message, progress, status
}
```

- `task.events` и `task.messages` поддерживают синхронные `get(id)` и `find({filter} = {})`. Сообщения строятся из событий `message` и имеют собственные ID. Событие и его данные доступны только для чтения.
- `for await` по `task.events` и `subscribe()` у результата `create()` читают журнал с начала. У задачи из `get()` или `find()` они ждут новых событий. Параметр `after` начинает чтение сразу после указанного события этой задачи. Неизвестный или чужой ID вызывает `ReferenceError`.
- Для задачи из архива без локального исполнения `subscribe({after})` читает публичные события до границы ожидания или конца сохранённой истории на момент подписки. Подписка без `after` у такой задачи сразу закрывается. Скрытое событие нельзя использовать как начальную позицию.
- У каждой подписки своя позиция. Выход через `break` закрывает только эту подписку. После последнего события завершённой задачи поток закрывается сам.
- `task.emit(type, data)` добавляет пользовательское событие с JSON-данными. Пустое имя, системный тип и запись после завершения вызывают `TypeError`.
- При паузе текущая подписка заканчивается на событии статуса. При запросе ввода или подтверждения подписчик получает также событие `inputRequired` или `approvalRequired` с ID вызова, после чего подписка закрывается. После продолжения используйте `subscribe({after: last.id})` с последним полученным событием. Повторная отмена не добавляет событий.
- При доступной возможности JS `message` метод `event.toMessage()` создаёт сообщение для канала. Поля `meta` и `data` читаются через `Codec.unmarshal(envelope.getField("meta"))` и аналогично для `data`. Вложения лежат в отдельных полях, имя каждого указано в `part.field`.

Журнал пополняется даже без подписчиков. При настроенной `[runtime.database]` публичная история сохраняется в SurrealDB при переходах задачи. Потоковые фрагменты `delta` доступны только во время генерации. [Тесты JS API](../crates/server/tests/tasks.rs).

#### Потоковый ответ агента

Если в `[[model]]` задано `stream = true`, активные подписки получают события `delta` с полями `data.requestId` и `data.text`. Одна задача может вызвать модель несколько раз. Для предварительного просмотра группируйте фрагменты по `requestId`. Подпишитесь до `run()`, чтобы увидеть начало генерации.

```js
const agent = Agent.get("stock_assistant");
const task = agent.tasks.create(Task.builder().setMessage("Проверь остаток A-17.").build());
const events = task.events.subscribe();
agent.run(task);
let lastId;
try {
    for await (const event of events) {
        if (event.type === "delta") {
            console.log(event.data.requestId, event.data.text);
        } else {
            lastId = event.id;
        }
    }
} catch (error) {
    if (error.code !== "EVENT_STREAM_OVERFLOW") throw error;
    for await (const event of task.events.subscribe(lastId ? {after: lastId} : {})) {
        if (event.type !== "delta") lastId = event.id;
    }
}
await task.wait();
if (task.status === "completed") console.log(task.result.message.content);
```

Временные фрагменты доступны только с момента подписки. Они не расходуют `maxEvents`, не входят в `task.messages` и не возвращаются через `get()` или `find()`. Для `after` нужен ID события журнала. Полный текст уже содержится в `final` и `task.result`. При обрыве потока частичный текст не становится итогом.

Runtime хранит до 64 последних фрагментов на задачу, пока есть подписчики. У каждого читателя своя позиция. Если он отстал больше чем на 64 фрагмента, следующий `next()` отклоняется с `AgentError` и кодом `EVENT_STREAM_OVERFLOW`. Закрывается только эта подписка. Можно продолжить по последнему ID журнала или дождаться результата через `task.wait()`.

### Ожидание и результат задачи

`await task.wait()` возвращает тот же объект задачи при паузе, ожидании ответа или завершении. Для чтения результата и ожидания в режиме `strict` нужно право `view` на агента. Параметр `timeout` задаёт срок ожидания в целых неотрицательных миллисекундах. При превышении срока можно повторить ожидание.

```js
const task = Agent.get("stock_assistant").tasks.create(
    Task.builder().setMessage("Проверь остаток.").build()
);
const pending = task.wait({timeout: 5000});
await task.cancel();
const finished = await pending;
console.log(finished === task, finished.status); // true canceled
```

Итог доступен через любую ссылку на задачу. [Тесты на границе Rust и JS](../crates/runtime/src/bindings/task.rs) проверяют ответы модели, продолжение после ввода и защиту от устаревших результатов.

| Статус | Что доступно после `wait()` |
|---|---|
| `completed` | `task.result` содержит `message`, `finishReason` и при структурированном ответе `json`. Те же данные доступны в единственном событии `final`. По `message.id` можно найти реплику в `task.messages`. |
| `paused`, `inputRequired`, `approvalRequired` | Задача открыта. `result`, `error` и `finishedAt` ещё не определены. |
| `failed`, `rejected`, `expired` | `task.error` содержит экземпляр `SporeError`. Ожидание возвращает задачу, в журнале есть событие `error` с `fatal: true`. |
| `canceled` | `task.result` и `task.error` равны `undefined`, как и до завершения. |

При `finishReason: "length"` сохраняется частичный текст. Оборванный структурированный ответ и запрос вызова инструмента не становятся итогом. Событие `final` появляется только при успехе.

## Tool

[Пример проекта](../examples/project/llm) объединяет `Tool.get` и `Model.get`. Модуль приложения передаёт описание функции в первом запросе, проверяет имя и число вызовов, запускает локальный обработчик и отправляет результат модели с исходным `toolCallId`. Второй запрос возвращает JSON. [Интеграционный тест](../crates/server/tests/chat.rs) запускает этот же код с локальным HTTP-сервером.

Локальный инструмент можно вызвать из инстанса без агента и модели. Укажите в `input_schema` путь к [файлу JSON Schema](../examples/config/schemas/check_stock.json) относительно каталога TOML. Укажите экспортированную функцию модуля и перечислите разрешённые ID в `[[instance]]`. При явном выборе JS API включите `tool` для вызывающего кода.

```toml
[access]
mode = "strict"

[[module]]
name = "inventory"
entrypoint = "inventory.js"

[[module]]
name = "app"
entrypoint = "app.js"

[[tool]]
id = "check_stock"
module = "inventory"
handler = "checkStock"
description = "Узнать остаток по артикулу"
max_concurrent = 4
timeout = "30s"
input_schema = "schemas/check_stock.json"

[[instance]]
id = "worker"
module = "app"
tools = ["check_stock"]

[[instance.access.tool]]
id = "check_stock"
actions = ["view", "call"]
```

```js
// inventory.js
export function checkStock({sku}) {
    return {sku, count: sku === "A-17" ? 5 : 0};
}
```

```js
// app.js
const stock = Tool.get("check_stock");
const result = await stock.call({sku: "A-17"});
console.log(result.count); // 5
```

- `Tool.get(id)` синхронно возвращает инструмент. Неизвестный или скрытый ID даёт `ReferenceError`. Без списка `tools` доступных инструментов нет даже при отключённой проверке `Access`.
- Для локального инструмента `stock.definition()` возвращает копию описания для `model.chat(messages, {tools: [stock.definition()]})`. В режиме `strict` нужно право `view`. Право `call` проверяется отдельно.
- `stock.call(args)` фиксирует аргументы при вызове и возвращает Promise. Runtime проверяет объект по JSON Schema до загрузки модуля. Обработчик может быть асинхронным. Аргументы и результат должны быть представимы в JSON.
- Для `module = "..."` каждый вызов получает новый JS-контекст с правами инициатора. В агентском цикле действуют также ограничения агента. По умолчанию доступны разрешённые модулем `console` и `bytes`. Поле `capabilities` внутри `[[tool]]` задаёт явный набор в пределах возможностей модуля. Список инструментов группы в этот контекст не передаётся.
- Значения лимитов в примере действуют по умолчанию. Все инстансы делят `max_concurrent` одного инструмента. Ожидание свободного места входит в `timeout`. Автоматических повторов нет.
- При отказе в вызове, несоответствии схеме, таймауте или сбое обработчика Promise отклоняется с `ToolError`. Поля `details.toolId` и `details.callId` связывают ошибку с инструментом и конкретным вызовом. Для ошибок преобразования аргументов в JSON используется `TypeError`.

### Инструмент работающего инстанса

Для доступа к состоянию работающего JS-модуля укажите `instance` вместо `module`. Значение — ID группы с одним инстансом. Например, обработчик может читать счётчик, который основной код обновляет при получении сообщений.

```toml
[[channel]]
id = "updates"
capacity = 32
publish = true

[[module]]
name = "inventory"
entrypoint = "inventory.js"
[module.js]
capabilities = ["channel"]

[[instance]]
id = "cache"
module = "inventory"
[[instance.scheduler]]
min = 1
max = 1
[[instance.access.channel]]
id = "updates"
actions = ["recv"]

[[tool]]
id = "update_count"
instance = "cache"
handler = "updateCount"
input_schema = "schemas/update_count.json"
[tool.annotations]
read_only = true
```

В `inventory.js` основной цикл и экспорт используют одну переменную.

```js
let count = 0;
export function updateCount() {
    return {count};
}

const updates = Channel.get("updates");
while (true) {
    await updates.recv();
    count++;
}
```

Включите `update_count` в список `tools` вызывающего инстанса или агента. Вызов из JS выглядит как `await Tool.get("update_count").call({})`. Проверки схемы, прав на инструмент, подтверждения и хуки общие с инструментами модуля.

- Конфигурация требует ровно одну цель и `min = max = 1` для группы. Для `instance` набор JS API определяется при запуске инстанса. Поле `capabilities` в таком `[[tool]]` запрещено.
- Глобальные API и накопленные данные принадлежат инстансу. Право `call` позволяет запросить операцию с его полномочиями. Публикуйте только доверенные функции и проверяйте, какие данные они возвращают. Данные разных пользователей разделяет приложение.
- В [пуле инстансов](ai/exec-pool.md#412-инструменты-инстансов) `Tool.call()` фиксирует адрес запуска и дедлайн до постановки запроса в очередь. Все инструменты одного инстанса выполняются по очереди. На `await` основной цикл может продолжить работу, поэтому состояние между двумя чтениями может измениться.
- До запуска инстанса, при отсутствии вызываемого экспорта и при остановке до передачи операции возвращается `TOOL_UNAVAILABLE`. Если инстанс завершился после передачи операции и ответ не получен, возвращается `UNKNOWN_TOOL_RESULT`. Повтора на следующем запуске нет.
- Ожидание в очереди и ожидание свободного места входят в `timeout`. Просроченный запрос пропускается. Если обработчик уже начался, истечение таймаута прекращает ожидание у вызывающего кода. Обработчик может завершиться позже. До его завершения или выхода инстанса очередь занята. При неизвестном исходе агент завершает задачу с `UNKNOWN_TOOL_RESULT`.
- [Контекст инструмента](#контекст-локального-инструмента) формируется заново для каждого вызова. Для `emit()` и `readArtifact()` учитываются и права инстанса на агента-владельца задачи. Сохранённые методы контекста после завершения или отмены вызова дают `TOOL_CANCELLED`.

### Внешний инструмент MCP

Для вызова [опубликованного `check_stock`](#публикация-инструментов-через-mcp) из другого проекта объявите локальное имя `warehouse_stock`. Укажите секрет из `[[mcp]].clients` сервера. Добавьте `warehouse_stock` в список `tools` вызывающей группы инстансов или агента и предоставьте права на этот ID.

```toml
[[http-client]]
id = "warehouse"
base_url = "http://127.0.0.1:8090/"
headers = { Authorization = "Bearer REPLACE_WITH_SECRET" }

[[tool]]
id = "warehouse_stock"
http_client = "warehouse"
mcp = { url = "mcp", tool = "check_stock" }
```

```js
const stock = Tool.get("warehouse_stock");
const definition = await stock.definition();
const result = await stock.call({ sku: "A" });
```

`Tool.get()` выполняет локальную проверку. Для MCP `definition()` возвращает Promise, для локальных инструментов остаётся синхронным. Перед прямым `call()` отдельно запрашивать описание не требуется. Агент получает схему до расчёта контекстного окна. В режиме `strict` для прямого доступа к описанию нужно `view`, для вызова `call`, а для агентского цикла оба права нужны и агенту, и инициатору. Настроенный транспорт использует runtime. Доступ к инструменту сам по себе не даёт JS доступ к `HttpClient.get()`.

- **Адрес Streamable HTTP.** Без `http_client` нужен полный URL. Относительный путь разрешается через `base_url` именованного клиента в пределах того же источника. Поддерживаются HTTPS и HTTP на loopback. Указывайте токен в заголовке клиента. Служебные заголовки `Mcp-*` заполняет runtime.
- **Схема.** При первом обращении Spore запрашивает `tools/list`, следует `nextCursor` до 64 страниц и выбирает точное `mcp.tool`. Успешная схема кешируется на время работы проекта отдельно для каждого объявления `[[tool]]`. Локальное `description` заменяет удалённое. Для смены схемы перезапустите проект.
- **Вызов.** После проверки аргументов, хуков и подтверждений Spore вызывает `tools/call`. Метаданные задачи и `ToolContext` остаются внутри runtime. При работе по HTTP параметры, отмеченные сервером через `x-mcp-header`, дублируются в соответствующих HTTP-заголовках. Локальные `handler`, `context`, `capabilities` и `input_schema` для внешнего инструмента не задаются.
- **Ответ.** Клиент принимает JSON и SSE по [Streamable HTTP 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http). При наличии `structuredContent` возвращает его значение, проверяя объявленную `outputSchema`. Одна текстовая часть даёт строку. В остальных случаях возвращается массив частей `content` в исходном порядке.
- **Ошибки.** В пределах `timeout` допустимы две повторные попытки установки HTTP-соединения с паузами 50 и 150 мс. После отправки вызов не повторяется. При потере ответа или неверном ID возможен `UNKNOWN_TOOL_RESULT`. Удалённая ошибка `isError` даёт `TOOL_EXECUTION_FAILED` без содержимого ответа.

При включённом журнале действуют [правила восстановления MCP](#mcp-при-восстановлении). Права и подтверждения задают локальные аннотации инструмента. Удалённые подсказки из `tools/list` игнорируются. Повторная публикация внешнего инструмента пока не поддерживается.

#### MCP через stdio

Для [stdio 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio) укажите исполняемый файл и имя инструмента. Аргументы необязательны. Путь и имена ниже приведены для примера.

```toml
[[tool]]
id = "search_catalog"
timeout = "30s"
[tool.mcp]
command = "/opt/catalog/bin/catalog-mcp"
args = ["--readonly"]
tool = "search"
```

```js
const catalog = Tool.get("search_catalog");
const result = await catalog.call({ query: "A-17" });
```

Права, схема, подтверждения и формат результата общие с HTTP. Используйте `command` или `url`. Поле `http_client` применимо только к HTTP, `args` только к stdio.

- **Запуск.** Первый запрос схемы или вызов запускает процесс в каталоге конфигурации. Имя программы ищется в `PATH`. Относительный путь с каталогом, например `./bin/catalog-mcp`, разрешается от каталога конфигурации. Spore передаёт аргументы напрямую без командной оболочки. Из окружения родителя наследуется только `PATH`. Процесс работает с правами пользователя Spore. Запускайте только доверенные программы.
- **Состояние.** В пределах одного runtime одинаковые `command` и `args` используют общий процесс. Запросы к нему последовательны, включая запросы разных инструментов. Проверка прав выполняется по локальному ID каждого инструмента. Для изоляции состояния разных клиентов используйте отдельные процессы. Ожидание свободного процесса входит в `timeout`.
- **Обмен.** Одна строка UTF-8 содержит одно сообщение JSON-RPC. Лимит чтения одного ответа вместе с уведомлениями и разделителями составляет 1 МиБ. Spore игнорирует `stderr`. Клиенту не передаются диагностические сообщения дочернего процесса.
- **Завершение.** При отмене отправленного запроса Spore пытается передать `notifications/cancelled`, затем закрывает соединение. При штатном завершении процесса Spore закрывает stdin и ждёт до 500 мс перед принудительной остановкой дочернего процесса. После обрыва связи текущий вызов не повторяется. Следующий запрос запускает новый процесс. Кеш схемы сохраняется до перезапуска проекта.

### Публикация инструментов через MCP

Добавьте к [примеру с `check_stock`](#tool) сервер и клиента. Замените `REPLACE_WITH_SECRET` собственным секретом. Агент и модель для публикации не требуются.

```toml
[[http-server]]
id = "tools"
listen = "127.0.0.1:8090"

[[principal]]
id = "warehouse_reader"
[[principal.access.tool]]
id = "check_stock"
actions = ["view", "call"]

[[mcp]]
id = "warehouse"
http_server = "tools"
path = "/mcp"
tools = ["check_stock"]
clients = [{ principal = "warehouse_reader", token = "REPLACE_WITH_SECRET" }]

```

`tools` ограничивает публикацию списком локальных инструментов модулей и инстансов. В режиме `strict` клиенту нужны оба права `view` и `call`. При выключенной проверке прав и в режиме `permissive` каждый клиент с действительным токеном получает доступ ко всему списку. Для доступа извне используйте прокси с HTTPS. Сервер рассчитан на межсервисные вызовы и отклоняет POST с `Origin`.

Поддерживается [Streamable HTTP 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http) с одним JSON-ответом на запрос. Клиент отправляет POST на `/mcp` без предварительного `initialize`. Пример заголовков и тела запроса для `tools/call`.

```http
Authorization: Bearer REPLACE_WITH_SECRET
Content-Type: application/json
Accept: application/json, text/event-stream
MCP-Protocol-Version: 2026-07-28
Mcp-Method: tools/call
Mcp-Name: check_stock

{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "_meta": {
      "io.modelcontextprotocol/protocolVersion": "2026-07-28",
      "io.modelcontextprotocol/clientCapabilities": {}
    },
    "name": "check_stock",
    "arguments": { "sku": "A" }
  }
}
```

- `server/discover` сообщает версию и поддержку инструментов. `tools/list` возвращает доступные описания и схемы в порядке ID. Обе операции используют только `_meta` в `params`, соответствующий `Mcp-Method` и обходятся без `Mcp-Name`.
- `tools/call` повторно проверяет доступ. Неизвестный и скрытый ID дают одинаковую ошибку `-32602`. Версия, метод и имя инструмента должны совпадать в заголовках и теле. Схемы с `x-mcp-header` пока не поддерживаются.
- Обработчик получает `arguments`. Если запрошен локальный контекст, runtime сам назначает `callId`. Вызов выполняется вне задачи с обычными лимитами и хуками. При требовании подтверждения обработчик не запускается.
- Результат доступен как JSON в `result.structuredContent` и как текст в `result.content`. При ошибке инструмента сервер возвращает `result.isError = true` и код Spore без текста исключения JS.

### Свойства и фильтрация инструментов

Секция `[tool.annotations]` описывает поведение локального обработчика. В примере агент может читать только локальные данные. Для обращения к остаткам ему нужно подтверждение.

```toml
[[tool]]
id = "check_stock"
module = "inventory"
handler = "checkStock"
input_schema = "schemas/check_stock.json"

[tool.annotations]
read_only = true
open_world = false
sensitive = true

[[agent]]
id = "stock_assistant"
model = "assistant"
instruction = "Проверяй остатки по артикулу."
tools = ["check_stock"]

[agent.permissions]
read_only = true
allow_open_world = false

[agent.approval]
sensitive = true
expensive = true
```

| Аннотация | По умолчанию | Значение |
|---|---|---|
| `read_only` | `false` | Обработчик только читает данные. При `true` признак `destructive` игнорируется. |
| `destructive` | `true` | Запись может изменить или удалить существующие данные. |
| `open_world` | `true` | Вызов может обращаться к внешним участникам или системам. |
| `sensitive` | `false` | Скрывает содержимое вызова в событиях и у наблюдателей. |
| `expensive` | `false` | Операция может потребовать значительных затрат. |

Runtime сначала проверяет все ID в `tools`, затем применяет условия `[agent.permissions]` одновременно. `read_only = true` оставляет только чтение, `allow_destructive = false` исключает разрушительные операции, `allow_open_world = false` исключает обращения к внешним участникам. Без этих настроек список сохраняется. Встроенный `request_input` считается чтением с `open_world = true`, поэтому в примере он был бы исключён.

Порядок оставшихся инструментов сохраняется. Ограничения действуют при выборе схем для модели, в `fork()` и `Task.builder().setTools()`. Если инструмент доступен, `[agent.approval]` может потребовать [подтверждение](#подтверждение-вызова-инструмента) даже при `approval = "never"` у инструмента. Права `view` и `call` проверяются отдельно. Аннотации задаёт автор проекта. Runtime не анализирует код обработчика на соответствие заявленным свойствам.

### Чувствительные вызовы

При `[tool.annotations].sensitive = true` runtime ограничивает данные до публикации события.

- В журнал и подписки попадают ID вызова, имя инструмента и `sensitive: true` в `toolCall`, `approvalRequired` и `toolResult`. Аргументы, результат и причины запроса или отклонения скрыты. При успешном исполнении доступен `outcome: "success"`, при готовом ответе проверки — `outcome: "responded"`, при ошибке — `error.code`.
- В режиме `strict` одно право `view` позволяет видеть статус запроса. Для чтения `arguments` и `reason` через `task.approvals` требуется также `approve`. Без этого права оба поля отсутствуют.
- Проверки `beforeTool` видят исходные аргументы. Наблюдатели `afterTool`, включая фоновые, получают исход вызова без `arguments` и `result`. В контексте обработчика недоступен `emit`, даже если он запрошен в конфигурации.

Модель по-прежнему получает результат инструмента. Аннотация не скрывает содержимое пользовательских сообщений, сгенерированный моделью текст или записи, которые прикладной код сам выводит в журнал.

[Проверки политик](../crates/server/src/tests/agents.rs) · [Фильтры и подписки](../crates/server/tests/tasks.rs)

### Проверка перед вызовом инструмента

Добавьте `[tool.hooks]` к описанию `check_stock` перед `[[instance]]`. В `inventory.js` экспортируйте проверку рядом с `checkStock`.

```toml
[tool.hooks]
before_tool = [{ module = "inventory", handler = "checkSku" }]
```

```js
export function checkSku(call) {
    if (call.tool.id === "check_stock" && !call.arguments.sku.startsWith("A-")) {
        return call.deny("Недоступная группа товаров");
    }
    return call.allow();
}
```

Для общей проверки всех инструментов агента используйте `[agent.hooks]` с таким же массивом `before_tool`. Вызов через `Tool.get(id).call(args)` проходит проверки инструмента. При вызове из агентского цикла следом идут проверки агента и [задачи](#хуки-инструментов-задачи). К встроенному `request_input` применяются проверки агента и задачи. Временная копия через `fork()` наследует проверки исходного агента.

- Runtime проверяет экспорт при запуске проекта. В этот момент выполняется код верхнего уровня модуля с субъектом `anonymous`. Саму функцию проверки runtime вызывает после проверки прав и схемы аргументов. Каждая проверка получает отдельную JS-среду с правами вызова и возможностями из привязки.
- Снимок `call` доступен только для чтения, включая вложенные поля. Он содержит `id`, `name` (`beforeTool`), `phase` (`before`), `timestamp`, `subject`, `metadata`, `tool.id`, `arguments` и `callId`. При наличии агента и задачи доступны `agent.id` и `task.id`. Поле `executionId` содержит ID задачи или, для прямого вызова, `callId`.
- Проверка может быть асинхронной. Верните `call.allow()` или `undefined`, чтобы перейти к следующей проверке. Для [подтверждения вызова](#подтверждение-вызова-инструмента) верните `call.requestApproval(reason)` с непустой строкой. Чтобы предложить [готовый ответ](#готовый-ответ-из-beforetool), верните `call.respond(result)`. Явный запрет `call.deny(reason)`, исключение, неподдерживаемое решение или таймаут останавливают цепочку до запуска инструмента. Фоновый режим запрещён.
- Для проверки по умолчанию действует таймаут 5 секунд. Предел можно задать в `limits.execution_timeout` привязки в пределах лимита модуля. Проверки входят в общий таймаут инструмента и занимают его место в `max_concurrent`.
- При отказе прямой вызов получает `ToolError` с кодом `TOOL_ACCESS_DENIED`. В агентском цикле модель получает этот код через `toolResult` без внутренней причины. Отклонённый `request_input` не переводит задачу в ожидание ввода.

[Проверки прямых вызовов](../crates/server/tests/tools.rs) · [Порядок проверок](../crates/server/src/tests/agents.rs) · [Отказ в агентском цикле](../crates/server/tests/tasks.rs)

### Готовый ответ из beforeTool

Проверка может вернуть результат из кеша. В примере для артикула `A-17` результат уже известен. Для остальных артикулов runtime вызовет обычный обработчик, если все проверки пройдут.

```toml
[tool.hooks]
before_tool = [
    { module = "inventory", handler = "cachedStock" },
    { module = "inventory", handler = "checkSku" },
]
```

```js
// inventory.js
export function cachedStock(call) {
    if (call.arguments.sku === "A-17") {
        return call.respond({sku: "A-17", count: 5});
    }
}
```

- `respond()` копирует значение при создании решения. Действуют те же требования к JSON, что и для результата инструмента. Допускается `null`. Вызов без значения или с `undefined` вызывает `TypeError` внутри проверки.
- После предложения ответа выполняются оставшиеся проверки инструмента, агента и задачи. Одинаковые JSON-значения допустимы. Разные ответы, последующий запрет или необработанная ошибка проверки дают `TOOL_ACCESS_DENIED`. Обработчик при этом не запускается.
- [Требования подтверждения](#подтверждение-вызова-инструмента) сохраняются. Пока задача ждёт решения, ответ хранится в памяти и не публикуется. При [перезапуске](#хуки-при-восстановлении) он теряется. После одобрения runtime повторно проверяет доступ и возвращает сохранённое значение с тем же `callId`. При отказе, отмене или истечении срока ответ отбрасывается.
- Прямой вызов `Tool.get(id).call(args)` получает значение как обычно. В задаче расходуется один вызов инструмента. В событии `toolResult` и снимке `afterTool` будет `outcome: "responded"`. Для [чувствительных вызовов](#чувствительные-вызовы) содержимое ответа скрыто.
- Для `request_input` допустима только строка. Готовый ответ передаётся модели как результат инструмента. Событие `inputRequired` и пользовательская реплика не создаются.

[Проверка JSON и конфликтов](../crates/server/tests/tools.rs) · [Подтверждение, отмена и готовый ответ на запрос ввода](../crates/server/tests/tasks.rs)

### Наблюдение за результатом инструмента

Добавьте `after_tool` в существующую секцию `[tool.hooks]` или `[agent.hooks]`. В примере проверка и наблюдатель используют разные экспорты одного модуля.

```toml
[tool.hooks]
before_tool = [{ module = "inventory", handler = "checkSku" }]
after_tool = [{ module = "inventory", handler = "recordStock", background = true }]
```

```js
// inventory.js
export function recordStock(call) {
    console.log(call.callId, call.tool.id, call.outcome, call.error?.code);
}
```

После проверки прав и схемы runtime отслеживает исход вызова с момента постановки в очередь инструмента. При вызове из агента сначала идут наблюдатели задачи, затем агента и инструмента. Внутри каждого уровня сохраняется порядок объявления. Прямой вызов из JS использует только список инструмента. Наблюдатели наследуются при `fork()`.

Для [чувствительных вызовов](#чувствительные-вызовы) поля `arguments` и `result` отсутствуют. В остальных случаях снимок содержит поля [beforeTool](#проверка-перед-вызовом-инструмента) с тем же `callId`, новым `id`, именем `afterTool`, фазой `after` и временем фиксации исхода. Поле `started` указывает, что runtime приступил к выполнению JS-модуля инструмента. Снимок и вложенные данные доступны только для чтения. Методы принятия решения отсутствуют.

| `outcome` | Данные |
|---|---|
| `success` | `result` содержит ответ инструмента, включая `null`, или ответ на `request_input`. |
| `responded` | Проверка вернула готовый ответ. Поле `started` равно `false`. |
| `denied` | Проверка `beforeTool` или решение по запросу подтверждения отклонили вызов. Поле `error.code` равно `TOOL_ACCESS_DENIED`. |
| `error` | В `error.code` доступен код ошибки, например `TOOL_EXECUTION_FAILED`. Текст исключения исключён. |
| `canceled` | Вызов прерван до начала исполнения либо задача завершена во время ожидания ввода. Код ошибки — `TOOL_CANCELLED`. |
| `unknown` | После начала исполнения результат утрачен. Код ошибки — `UNKNOWN_TOOL_RESULT`. |

Если `request_input` открыл вопрос, агент вызывает наблюдателя при продолжении после `task.send()`. До поступления ответа успешного уведомления нет. Учитывайте, что наблюдатель получает аргументы и ответ пользователя. Ограничивайте его возможности и избегайте записи чувствительных данных в журнал.

По умолчанию вызывающий код ждёт наблюдателей. К этому моменту место в `max_concurrent` освобождено, а агент уже записал `toolResult` для известного исхода. У наблюдателя собственный таймаут, по умолчанию 5 секунд. Возвращаемое значение игнорируется. Ошибка или таймаут наблюдателя оставляет предупреждение в журнале runtime. Следующий наблюдатель получает исходный снимок. Повторного исполнения инструмента нет.

При `background = true` runtime помещает уведомление в общую для инструментов, моделей, шагов и задач очередь на 64 обработчика. В неё же попадают оставшиеся уведомления при прерывании вызова и завершении задачи с неизвестным исходом. При переполнении уведомление пропускается с предупреждением. При остановке процесса доставка не гарантируется.

[Реализация](../crates/runtime/src/executor/hooks/after.rs) · [Фоновая доставка](../crates/server/tests/tools.rs) · [Порядок и сбои наблюдателей](../crates/server/src/tests/agents.rs) · [Отмена и ввод](../crates/server/tests/tasks.rs)

### Хуки инструментов задачи

В `[agent.hooks]` перечислите обязательные обработчики. В `[agent.task_hooks]` укажите, какие дополнительные проверки и наблюдатели можно выбрать для отдельной задачи. Например, чтобы проверять группу товаров и вести журнал только для некоторых задач, перенесите привязки из примера выше в описание агента `stock_assistant`.

```toml
[agent.task_hooks]
before_tool = [{ module = "inventory", handler = "checkSku" }]
after_tool = [{ module = "inventory", handler = "recordStock", background = true }]
```

```js
const request = Task.builder()
    .setMessage("Проверь остаток A-17.")
    .onBeforeTool({module: "inventory", handler: "checkSku"})
    .onAfterTool({module: "inventory", handler: "recordStock"})
    .build();
const agent = Agent.get("stock_assistant");
const task = agent.tasks.create(request);
agent.run(task);
await task.wait();
```

- Билдер принимает только имена модуля и экспорта. Возможности, таймаут и фоновый режим задаются в TOML. Функция, лишнее поле или повтор привязки в одной фазе дают `TypeError`.
- `build()` фиксирует выбор и порядок обработчиков для каждой фазы. При каждом `create()` runtime сверяет фазу, модуль и экспорт со списком конкретного агента. При несовпадении возникает `AccessDeniedError` до регистрации задачи и диалога.
- `task.subtasks.create()` наследует хуки родительской задачи. Новые обработчики идут следом. Повторно выбранный родительский хук вызывается один раз. Обязательные хуки инструмента и агента действуют независимо от выбора задачи.
- `agent.fork()` и `Agent.builder().from(agent).build()` наследуют список разрешённых привязок исходного агента. При создании через `Agent.builder()` без `from()` список пуст.

[Проверка порядка, наследования и отказов](../crates/server/tests/tasks.rs)

### Хуки запуска задачи

Пара `beforeRun` и `afterRun` охватывает всё выполнение задачи. Пауза, подтверждение и ожидание пользовательского ввода сохраняют запуск. Задачи, которые отклонены или отменены до начала работы, пропускают оба хука.

Например, для агента `stock_assistant` можно проверять модель при запуске и включать отчёт о расходе токенов для отдельных задач. Укажите привязки к экспортам модуля `policy` в секциях агента.

```toml
[agent.hooks]
before_run = [{ module = "policy", handler = "checkModel" }]

[agent.task_hooks]
after_run = [{ module = "policy", handler = "report", capabilities = ["console"] }]
```

```js
// policy.js
export function checkModel(call) {
    if (call.model.id !== "assistant") return call.deny("Модель не разрешена");
}

export function report(call) {
    console.log(call.task.id, call.status, call.usage.steps, call.usage.totalTokens);
}
```

```js
const agent = Agent.get("stock_assistant");
const request = Task.builder()
    .setMessage("Проверь остаток A-17.")
    .onAfterRun({module: "policy", handler: "report"})
    .build();
const task = agent.run(agent.tasks.create(request));
await task.wait();
```

- При первом переходе в `working` до выделения номера шага выполняются проверки агента, затем проверки задачи. `allow()` и `undefined` разрешают запуск. При отказе, исключении, таймауте или неверном решении задача получает статус `failed` с кодом `RUN_ACCESS_DENIED`. Проверка расходует время задачи. Генерация и счётчик шагов начинаются после допуска.
- Оба хука получают неизменяемый снимок с `id`, `name`, `phase`, `timestamp`, `subject`, `executionId` (ID задачи), `metadata`, `task.id`, `agent.id` и `model.id`. Текст запроса, результат задачи, аргументы инструментов и причина отказа в снимок не входят.
- После фиксации итогового статуса `afterRun` получает `status`, `usage` в формате `task.usage`, признак допуска `started` и `outcome` (`success`, `denied`, `error`, `unknown` или `canceled`). При неуспехе доступен `error.code`. Отмена даёт `RUN_CANCELLED`, истечение срока ввода даёт `TASK_EXPIRED`. Наблюдатели задачи идут перед наблюдателями агента.
- `task.wait()` отслеживает состояние задачи. Он может завершиться до окончания `afterRun`. Сбой наблюдателя сохраняет исход задачи. При `background = true`, отмене или завершении приостановленной задачи уведомления попадают в [общую очередь](#наблюдение-за-результатом-инструмента).

[Порядок и наследование привязок](#хуки-инструментов-задачи) · [Агентский цикл](../crates/agent/src/registry/runner.rs) · [Проверки запуска, паузы и завершения](../crates/server/tests/tasks.rs)

### Уведомления о смене статуса задачи

Runtime ставит уведомление в очередь после записи события `status` в журнал. Наблюдатель получает снимок перехода, даже если задача уже успела сменить состояние снова.

| Хук | Переход | Когда он происходит |
|---|---|---|
| `onPause` | `submitted` или `working` → `paused` | Задача в очереди приостанавливается сразу. Работающая задача сначала доходит до границы шага. |
| `onResume` | `paused` → `submitted` | После `task.resume()` задача возвращается в очередь. Исполнитель может начать работу позже. |
| `onCancel` | Любое открытое состояние → `canceled` | Учитывается отмена до запуска, во время работы, в ожидании и при каскадной отмене подзадач. |

Например, для всех задач агента можно регистрировать отмену, а для отдельных задач дополнительно отслеживать паузы и продолжения. Добавьте привязки к экспортам модуля `audit` в описание агента.

```toml
[agent.hooks]
on_cancel = [{ module = "audit", handler = "record", capabilities = ["console"] }]

[agent.task_hooks]
on_pause = [{ module = "audit", handler = "record", capabilities = ["console"] }]
on_resume = [{ module = "audit", handler = "record", capabilities = ["console"] }]
```

```js
// audit.js
export function record(event) {
    console.log(event.task.id, event.eventId, event.previousStatus, event.status);
}
```

```js
const observer = {module: "audit", handler: "record"};
const request = Task.builder()
    .setMessage("Проверь остаток A-17.")
    .onPause(observer)
    .onResume(observer)
    .build();
const agent = Agent.get("stock_assistant");
const task = agent.run(agent.tasks.create(request));
```

- `eventId` и `timestamp` совпадают с ID и временем записи `status` в `task.events`. Снимок содержит `previousStatus`, `status`, `usage` на момент перехода, `id`, `name`, `phase` (`"after"`), `executionId`, `subject`, `metadata`, `task.id`, `agent.id` и `model.id`. Все поля доступны только для чтения. Текст сообщений и аргументы инструментов в снимок не входят.
- Действуют [правила выбора и наследования хуков задачи](#хуки-инструментов-задачи). Runtime ставит в очередь сначала обработчики задачи, затем обработчики агента. При отмене начатого запуска `onCancel` попадает в очередь перед `afterRun`. До запуска возможен только `onCancel` из этой пары.
- Повторная отмена и отклонённые команды не создают уведомлений. Ответ на вопрос и решение по инструменту не вызывают `onResume`. Методы `agent.pause()` и `agent.resume()` управляют очередью агента и сами по себе не меняют статусы задач.
- Уведомления всегда используют [общую очередь](#наблюдение-за-результатом-инструмента), независимо от `background`. Команды управления задачей не ждут обработчиков. При переполнении очереди или остановке runtime уведомление можно потерять. Для проверки конкретного перехода используйте журнал задачи.

[Подготовка снимка](../crates/agent/src/registry/hooks.rs) · [Переходы задачи](../crates/agent/src/registry/events.rs) · [Тесты порядка и каскадной отмены](../crates/server/tests/tasks.rs)

### Хуки шага агента

Шаг включает подготовку запроса, генерацию ответа и все вызовы инструментов из этого ответа. Например, чтобы разрешить повторные запросы только к модели `assistant` и видеть исход каждого шага, добавьте в конфигурацию агента следующие привязки к модулю `policy`.

```toml
[agent.hooks]
after_step = [{ module = "policy", handler = "logStep", capabilities = ["console"] }]

[agent.task_hooks]
before_step = [{ module = "policy", handler = "checkStep" }]
```

```js
// policy.js
export function checkStep(call) {
    if (call.step > 1 && call.model.id !== "assistant") {
        return call.deny("Повторный запрос к этой модели запрещён");
    }
}

export function logStep(call) {
    console.log(call.task.id, call.step, call.outcome, call.error?.code);
}
```

```js
const agent = Agent.get("stock_assistant");
const request = Task.builder()
    .setMessage("Проверь остаток A-17.")
    .onBeforeStep({module: "policy", handler: "checkStep"})
    .build();
const task = agent.run(agent.tasks.create(request));
await task.wait();
```

- `beforeStep` вызывается после проверки лимитов и выделения номера шага, перед подготовкой контекста модели. Проверки агента идут первыми, затем проверки задачи. `allow()` и `undefined` разрешают шаг. При отказе, исключении, таймауте или неверном решении задача завершается с `STEP_ACCESS_DENIED`. Такой шаг учитывается в `task.usage.steps`, обращения к модели нет.
- `afterStep` вызывается сначала у задачи, затем у агента. При ожидании подтверждения или ответа на `request_input` шаг остаётся открытым. Цикл продолжает его без повторного `beforeStep`. Даже если вопрос был последним вызовом, сначала отрабатывает `afterTool`, затем `afterStep`, и только потом возможен новый шаг.
- В неизменяемом снимке есть `name`, `phase`, `id`, `timestamp`, `subject`, `executionId`, `metadata`, `agent.id`, `task.id`, `model.id`, номер шага `step` с единицы и общий с моделью `requestId`. Текст диалога, аргументы и результаты инструментов в снимок не входят.
- Наблюдатель получает `started` и `outcome`. При `success` значение `result.final` показывает, вернула ли модель итоговый ответ. Если результат инструмента, включая обрабатываемую ошибку, передаётся модели на следующем шаге, `final` равно `false`. При `denied`, `error`, `unknown` или `canceled` доступен `error.code`. Например, отмена прерывает шаг с `STEP_CANCELLED`, истечение срока ввода даёт `TASK_EXPIRED`.
- Выбор и наследование привязок работают [как у инструментов](#хуки-инструментов-задачи). При `background = true` и при остановке задачи до вызова наблюдателя уведомление попадает в [общую очередь](#наблюдение-за-результатом-инструмента).

[Границы шага](../crates/agent/src/registry/runner.rs) · [Проверки агента](../crates/agent/src/registry/hooks.rs) · [Тесты продолжения и остановки](../crates/server/tests/tasks.rs)

### Хуки запросов модели

Агент вызывает `beforeModel` и `afterModel` один раз на `requestId`. Повторные HTTP-попытки и все фрагменты потокового ответа входят в тот же запрос. Прямой вызов `model.chat()` обходит агентский цикл.

Например, для агента `stock_assistant` можно ограничить число сообщений во всех запросах и выборочно записывать расход токенов. Добавьте привязки к секциям агента. Модуль `policy` должен быть объявлен в проекте.

```toml
[agent.hooks]
before_model = [{ module = "policy", handler = "checkContext" }]

[agent.task_hooks]
after_model = [{ module = "policy", handler = "logUsage", capabilities = ["console"] }]
```

```js
// policy.js
export function checkContext(call) {
    if (call.messageCount > 40) return call.deny("Слишком длинная история");
    return call.allow();
}

export function logUsage(call) {
    console.log(call.requestId, call.outcome, call.result?.usage?.totalTokens);
}
```

```js
const agent = Agent.get("stock_assistant");
const request = Task.builder()
    .setMessage("Проверь остаток A-17.")
    .onAfterModel({module: "policy", handler: "logUsage"})
    .build();
const task = agent.run(agent.tasks.create(request));
await task.wait();
```

После проверки прав и подготовки контекста идут проверки агента, затем выбранные через `onBeforeModel` проверки задачи. Для наблюдателей порядок уровней обратный. Выбор и наследование привязок работают [как у инструментов](#хуки-инструментов-задачи).

Оба обработчика получают неизменяемый снимок. В нём есть `name`, `phase`, `id`, `timestamp`, `subject`, `executionId` (ID задачи), `metadata`, `agent.id`, `task.id`, `model.id`, `requestId`, номер шага `step`, `stream`, `maxTokens`, `messageCount` и `toolCount`. Счётчики относятся к подготовленному запросу. Содержимое сообщений, схемы и аргументы инструментов, ключ и тело HTTP-ответа в снимок не входят.

- `beforeModel` разрешает запрос через `allow()` или `undefined`. При `deny(reason)`, исключении, таймауте или неверном решении задача завершается с `MODEL_ACCESS_DENIED` до `modelStart` и отправки HTTP. Причина отказа остаётся внутри проверки.
- `afterModel` получает `started` (началась генерация) и `outcome`. При `success` в `result` есть `finishReason`, `toolCallCount` и `usage`. При `denied`, `error` и `canceled` доступен `error.code`. При прерывании запроса это `MODEL_CANCELLED`. Исход относится к запросу, сама задача ещё может исчерпать бюджет или завершиться ошибкой инструмента.
- По умолчанию агент ждёт наблюдателей. Сбой обработчика оставляет предупреждение и сохраняет исход запроса. Для `background = true` и оставшихся при отмене уведомлений действует [общая очередь наблюдателей](#наблюдение-за-результатом-инструмента).

[Агентский запрос](../crates/agent/src/registry/model.rs) · [Проверки отказа, повторов, потока и отмены](../crates/server/tests/tasks.rs)

### Контекст локального инструмента

Без поля `context` или при `context = []` runtime вызывает обработчик с одним аргументом. Чтобы получить второй аргумент, перечислите нужные поля в `[[tool]]`.

```toml
context = ["call_id", "remaining_ms", "agent_id", "task_id", "context_id", "emit"]
```

```js
export function checkStock({sku}, context) {
    console.log(context.callId, context.remainingMs());
    context.emit?.("progress", {sku, stage: "lookup"});
    return {sku, count: sku === "A-17" ? 5 : 0};
}
```

| Поле в TOML | Доступно обработчику |
|---|---|
| `call_id` | `context.callId` — ID текущего вызова в runtime. Значение совпадает с `details.callId` при ошибке вызова. |
| `remaining_ms` | `context.remainingMs()` — целые миллисекунды до ближайшего дедлайна исполнения. Время ожидания слота уже учтено. |
| `agent_id`, `task_id`, `context_id` | `context.agentId`, `context.taskId`, `context.contextId` — соответственно ID агента, задачи и диалога. Только при вызове из задачи. |
| `read_artifact` | [`await context.readArtifact({artifact, version, input})`](#чтение-артефакта-из-локального-инструмента) возвращает байты выбранной версии только при вызове из задачи. |
| `emit` | `context.emit(type, data)` — пользовательское событие в журнале текущей задачи. В `event.data` находятся `callId` и поле `data` с переданными данными. |

При прямом `Tool.get(id).call(args)` доступны только запрошенные `callId` и `remainingMs()`. Связь с задачей задаёт runtime. Вызывающий JS не может назначить её через аргументы. В режиме `strict` для публикации нужно право `emit` на агента и у инициатора, и у агента-исполнителя. Действуют [ограничения журнала](#лимиты-задачи).

Объект контекста доступен только для чтения в пределах одного вызова. Он не входит в `definition()` и входную схему модели. Попытка вернуть сам объект из обработчика приводит к `TOOL_EXECUTION_FAILED`. Приложение само отвечает за значения, которые оно копирует в ответ. Выбор полей контекста не меняет `capabilities` и права на тома.

### Чтение артефакта из локального инструмента

Чтобы обработчик получил доступ к байтам, явно включите `read_artifact` в его объявлении. Например, для модуля `checks` можно объявить инструмент, который проверяет размер выбранной версии.

```toml
[[tool]]
id = "inspect_bytes"
module = "checks"
handler = "inspect"
context = ["read_artifact"]
input_schema = "schemas/inspect_bytes.json"

[tool.annotations]
read_only = true
```

```js
export async function inspect(selector, context) {
    const bytes = await context.readArtifact(selector);
    return {size: bytes.byteLength};
}
```

Обработчик получает `Uint8Array` с копией содержимого. Формат данных и преобразования определяет проект. Возвращаемое значение инструмента должно быть совместимо с JSON. В журнал и запрос модели попадает результат обработчика с учётом обычных ограничений вызова.

- Селектор совпадает с элементом `artifact_list`. Обязательны имя `artifact` и номер `version`. Без `input: true` поиск идёт среди результатов текущей задачи. С этим флагом доступны только [явно переданные версии](#входные-артефакты-задачи).
- Флаг `read_artifact` даёт обработчику возможность выбрать любую из этих версий. Помимо прав на инструмент, требуется `view` на владельца задачи у инициатора, агента-исполнителя и, при вызове через `instance`, у работающего инстанса. Права на весь том не нужны. При прямом вызове вне задачи метод отсутствует.
- При отказе в доступе возникает `ACCESS_DENIED`. Лишние поля, в том числе `taskId` или путь, дают `TOOL_INVALID_ARGUMENTS`. Недоступная версия даёт `ARTIFACT_NOT_FOUND`. До чтения проверяется `max_artifact_size` задачи. При превышении лимита обработчик получает `ARTIFACT_TOO_LARGE`.


## Model

### Внешняя модель и model.chat

`Model.get(id)` возвращает общую для инстансов модель из `[[model]]`. Для вычислений нужен доступ `run` к этой модели. На уровне JS достаточно возможности `model`. Модуль не получает доступ к HTTP-клиенту или ключу модели через этот объект.

```toml
[[model]]
id = "assistant"
engine = "openai-chat"
base_url = "http://127.0.0.1:8000/v1/"
model = "Qwen"
```

Укажите в `model` имя, которое обслуживает сервер. По умолчанию модели используют общий системный HTTP-клиент с таймаутом 10 секунд и пределом ответа 1 МиБ. Для другого таймаута задайте `http_client` с ID объявленного `[[http-client]]`. Адрес `base_url` с завершающим `/` задаётся один раз у модели или клиента. Необязательный `api_key` содержит сам ключ. Не добавляйте его в репозиторий. При заданном ключе клиент не должен задавать `Authorization`.

Если сервер поддерживает поле `enable_thinking` на верхнем уровне запроса, укажите в `[[model]]` значение `true` или `false`. Для `openai-chat` настройка действует и при потоковой выдаче. Без неё Spore пропускает поле и сервер выбирает режим сам. В [Radio Helper](../examples/project/radio-helper/README.md#model-studio) режим размышления отключён для коротких голосовых ответов.

```js
const model = Model.get("assistant");
const messages = [{role: "user", content: "Назови столицу Италии."}];
const first = await model.chat(messages);
console.log(first.message.content, first.finishReason, first.usage);

messages.push(first.message, {role: "user", content: "Верни JSON с полем city."});
const result = await model.chat(messages, {responseFormat: {type: "json_object"}});
console.log(result.json.city);
```

Принимается непустой массив сообщений с ролями `system`, `user`, `assistant` и `tool`. Историю хранит вызывающий код. В итоговом JSON-ответе `message.content` остаётся строкой. Для `json_object` поле `json` содержит разобранный объект. Отсутствующие у провайдера значения `usage.inputTokens`, `usage.outputTokens` и `usage.totalTokens` пропускаются.

Явное `structured_output = false` в `[model.capabilities]` запрещает запрос JSON. Неизвестная поддержка JSON допускает запрос. Несовместимые режимы отклоняются до отправки. Для неверных аргументов и вызова `run` у внешней модели или `chat` у ONNX возвращается отклонённый Promise с `TypeError`. Ошибки модели дают `ModelError` с `code` и `details.modelId`. [План LLM](ai/llm.md#план-реализации-llm).

### Очередь и повторы model.chat

Обе секции необязательны. Ниже указаны значения по умолчанию.

```toml
[model.limits]
max_concurrent_requests = 16
max_queue_size = 128

[model.retry]
max_attempts = 1
backoff = "500ms"
max_backoff = "10s"
```

Все инстансы делят очередь одного ID модели. При занятом лимите активных запросов вызовы ждут по порядку. Переполнение даёт `MODEL_QUEUE_FULL`. Значение `max_queue_size = 0` отключает ожидание. Активный вызов занимает место до завершения, включая поток и паузы между попытками. Отмена освобождает место.

Чтобы разрешить два повтора, задайте `max_attempts = 3`. Таймаут HTTP-клиента действует на каждую попытку отдельно. Повторы возможны при таймауте, недоступности сервера, HTTP 429, повреждённом ответе или обрыве потока до первой выдачи текста. После первой выдачи текста, при отказе в доступе или нарушении запрошенной JSON-схемы автоматического повтора нет.

Первая пауза случайно выбирается между половиной `backoff` и полным значением. С каждой попыткой верхняя граница удваивается до `max_backoff`. Сервер может увеличить паузу через `Retry-After` в секундах или в формате HTTP-даты. Если он требует ждать дольше `max_backoff`, вызов завершается исходной ошибкой. При успехе после повтора `usage` суммирует известные счётчики всех попыток. Поле `usage.incomplete = true` означает, что часть данных отсутствует.

### Потоковая генерация

В `[[model]]` поле `stream` по умолчанию равно `false`. Переопределение в `Model.get` действует только на полученный объект. В обоих режимах `await` возвращает собранный ответ.

```js
const model = Model.get("assistant", {stream: true});
const result = await model.chat([{role: "user", content: "Опиши запуск Spore."}], {
    onText(text) {
        console.log(text);
    }
});
console.log(result.finishReason);
```

В потоковом режиме каждый вызов получает собственный внутренний канал. Объявлять его в конфигурации не требуется. Обработчик `onText` получает новые непустые фрагменты по порядку. Если он вернул Promise, Spore ждёт его завершения перед следующим вызовом. Исключение или отклонение Promise прерывает генерацию. При `stream = false` обработчик получает весь непустой текст за один вызов. Для получения только результата опустите `onText`.

Для передачи фрагментов другому инстансу укажите вместо `onText` опцию `channel: Channel.get("generation")`. Нужен опубликованный канал `message` с политикой `block` и право `send`. Читайте сообщения параллельно с генерацией. Полный канал приостанавливает чтение HTTP. Закрытие канала отменяет запрос. Spore оставляет канал открытым после завершения генерации.

Вызов `Codec.unmarshal(message.getField("event"))` возвращает событие с `requestId`. Его можно передать в опциях `chat()` либо получить автоматически. События `delta` содержат `text`, `done` содержит поля итогового ответа, `error` содержит `code` и `message`. Обрыв до завершения SSE даёт `MODEL_STREAM_INTERRUPTED`. Ошибки аргументов отклоняют Promise до отправки событий. [Пример обмена через канал](ai/llm.md#явный-канал-для-другого-инстанса).

### JSON Schema и вызовы функций

Параметр `maxTokens` в опциях `model.chat()` задаёт положительный целочисленный предел ответа. Адаптер передаёт его в поле `max_tokens`. Прямой вызов сохраняет переданную историю целиком.

Для ответа по схеме передайте `responseFormat` с полями `type: "json_schema"`, `name` и `schema`. Spore отправляет схему с `strict: true`, затем локально проверяет разобранный JSON. Поле `message.content` содержит исходную строку. При обрыве JSON или несовпадении со схемой Promise отклоняется. Ссылки на определения внутри схемы разрешены. Spore не загружает схемы из сети и файлов.

`options.tools` перечисляет доступные модели функции. Каждая имеет уникальное имя, необязательное описание и схему аргументов `inputSchema`. Имена функций и схем ответа содержат от 1 до 64 латинских букв, цифр, дефисов или подчёркиваний. Пример использует локальную таблицу остатков.

```js
const model = Model.get("assistant");
const messages = [{role: "user", content: "Сколько единиц A на складе?"}];
const options = {
    tools: [{
        name: "check_stock",
        description: "Узнать остаток по артикулу",
        inputSchema: {
            type: "object", properties: {sku: {type: "string"}},
            required: ["sku"], additionalProperties: false
        }
    }],
    responseFormat: {
        type: "json_schema", name: "stock",
        schema: {
            type: "object", properties: {count: {type: "integer"}},
            required: ["count"], additionalProperties: false
        }
    }
};
const stock = new Map([["A", 3]]);
for (let step = 0; step < 4; step++) {
    const result = await model.chat(messages, options);
    if (result.finishReason !== "tool_calls") {
        console.log(result.json.count);
        break;
    }
    messages.push(result.message);
    for (const call of result.message.toolCalls) {
        if (call.name !== "check_stock") throw Error("Неизвестный инструмент");
        const count = stock.get(call.arguments.sku) ?? 0;
        messages.push({role: "tool", toolCallId: call.id, content: JSON.stringify({count})});
    }
}
```

`chat()` возвращает запросы функций без автоматического исполнения. Для `finishReason === "tool_calls"` допускается `message.content === null`, поле `json` отсутствует. Spore проверяет имена и аргументы по переданным определениям. После сообщения ассистента в истории требуется по одному результату с соответствующим `toolCallId` на каждый вызов. Итоговый ответ проверяется по `responseFormat`, который модуль повторно передаёт при продолжении.

В `[model.capabilities]` значение `tools = false` запрещает функции. При `parallel_tool_calls = false` Spore запрашивает максимум один вызов на ответ и отклоняет ответ с несколькими вызовами. Без этого ограничения массив `toolCalls` сохраняет порядок провайдера.

### Мультимодальный ввод

Для `user` вместо строки можно передать непустой массив частей. В этом примере модуль имеет доступ к модели `assistant` и право чтения тома `frames`.

```js
const bytes = await Volume.get("frames").get("gate.jpg").read();
const result = await Model.get("assistant").chat([{
    role: "user",
    content: [
        { type: "text", text: "Сколько машин на снимке? Верни JSON с полем count." },
        { type: "image", data: bytes, mimeType: "image/jpeg" }
    ]
}], { responseFormat: { type: "json_object" } });
console.log(result.json.count);
```

| Часть | Данные | Возможность модели |
|---|---|---|
| `text` | Строка в `text` | Базовая |
| `image` | Нативный `Image` без `mimeType` кодируется в JPEG. Для байтов задайте `image/jpeg`, `image/png` или `image/webp` | `vision` |
| `audio` | Байты с `audio/wav` или `audio/mpeg` | `audio` |
| `video` | Байты с `video/mp4`. Используется расширение `video_url` для vLLM | `video` |

В `data` подходят `Bytes` и `Uint8Array`. Вызов фиксирует видимый диапазон массива до возврата Promise. Порядок частей сохраняется. Для готовых байтов Spore проверяет наличие данных и допустимость MIME-типа, декодирование выполняет сервер. Передавайте содержимое файла через `file.read()`. Сервер получает байты в base64 без пути к файлу. Весь запрос собирается в памяти.

Значение `false` в `[model.capabilities]` запрещает соответствующий тип ввода. Пропущенная настройка допускает запрос. При неподдерживаемой комбинации типа и MIME запрос отклоняется с `MODEL_UNSUPPORTED`. Пустые массивы, пропущенные части и поля с геттерами отклоняются с `TypeError`.

### Конфигурация ONNX и выбор устройства

```toml
[[model]]
id = "double_cpu"
engine = "onnxruntime"
path = "./model/double.onnx"
provider = "cpu"
```

`id`, `engine` и `path` обязательны. ID уникален в пределах конфигурации, относительный путь отсчитывается от каталога TOML. По умолчанию используется `provider = "cpu"`. Для `provider = "cuda"` укажите путь к GPU-библиотеке ONNX Runtime через `ORT_DYLIB_PATH`. Необязательный `device_id` задаёт индекс среди видимых процессу GPU, по умолчанию 0. Указание `device_id` для CPU вызывает ошибку разбора. [Сборка и запуск на NVIDIA](../examples/project/inference/README.md#запуск-на-nvidia)

На Linux x86_64 распакуйте архив `onnxruntime-linux-x64-1.23.2.tgz` из релиза ONNX Runtime. Перед запуском Spore задайте `ORT_DYLIB_PATH` с абсолютным путём к `lib/libonnxruntime.so.1.23.2` в распакованном каталоге. Эта пара проверена с крейтом `ort` версии `2.0.0-rc.15` и C API 23. [Релиз ONNX Runtime](https://github.com/microsoft/onnxruntime/releases/tag/v1.23.2) · [Команды установки и запуска](../examples/project/inference/README.md)

Spore открывает все ONNX-модели до запуска первого инстанса, включая конфигурации с `min = 0`. У каждого ID своя сессия. При недоступной библиотеке, отсутствующем или повреждённом файле либо неподдерживаемой сигнатуре `spore serve` возвращает ненулевой код и сообщает ID, путь модели и причину. Поддерживаются графы с одним входом и одним или несколькими именованными выходами. Каждый порт должен быть тензором `float32` или `uint8`.

Для CUDA ошибка регистрации провайдера или открытия сессии на выбранном устройстве завершает старт. Диагностика включает `device_id`. В успешно открытой сессии ONNX Runtime распределяет узлы графа по доступным ядрам, включая CPU для отдельных операций. [Провайдеры ONNX Runtime](https://onnxruntime.ai/docs/execution-providers/)

### Вызов из модуля

`Model.get(id)` синхронно возвращает модель из секции `[[model]]`. Неизвестный ID вызывает `ReferenceError`, аргумент другого типа — `TypeError`. Инстансы, запросившие один ID ONNX, используют общую сессию.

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

Устройства объявляют в `[[audio-input]]` и `[[audio-output]]`. Прямой доступ работает и без `[[signal-graph]]`. Вызов `get(id)` синхронно возвращает дескриптор, неизвестный ID вызывает `ReferenceError`. Все дескрипторы одного направления и ID внутри инстанса управляют одним сеансом. Режим задают `format`, `sample_rate` и `channels`. Для прямого доступа по умолчанию используются `F32`, 48 000 Гц и один канал. JS читает `format`, `sampleRateHz` и `channels`. Вход поддерживает только моно.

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
| `channel.close()` | `undefined` | Синхронно и окончательно закрывает запись. Без права `manage` в строгом режиме обычный канал выбрасывает `AccessDeniedError`. При ограничении со стороны графа или pipe возникает `TypeError`. |

Закрытие действует на всех участников. Накопленные элементы доступны до исчерпания. Ожидающие и последующие записи, а после исчерпания и чтения, завершаются с `ChannelClosedError extends SporeError`. `send()` и `recv()` отклоняют Promise, `tryRecv()` выбрасывает исключение синхронно. В ошибке есть `name`, `message`, `channelId`, `channelType`, `operation` (`send`, `recv` или `tryRecv`) и `generation` (`bigint` для `signal`, иначе `undefined`). Отмена и отказ оборудования остаются отдельными ошибками.

При наличии доступа у обычного канала без входящих `pipe` доступен повторяемый `close()`. Право закрытия не меняется после закрытия. Выход или перезапуск инстанса сохраняет очередь и её состояние. При нескольких отправителях приложение согласует, кто закрывает канал. Назначение `pipe` закрывается после последней доставки всех входящих маршрутов. Прямые отправители в него также получают ошибку закрытия.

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

## Пул инстансов

Все группы `[[instance]]` проекта используют общий пул рабочих потоков JS. В [примере ping-pong](../examples/project/pp/config.toml) две группы обмениваются сообщениями на одном потоке.

```toml
[runtime]
module_dir = "./src"
instance_threads = 1
```

- `instance_threads` задаёт число потоков ОС для выполнения JS-инстансов. Допустимы целые числа от 1 до 4 294 967 295. Это предел формата. Если ОС не может создать запрошенные потоки, запуск завершается ошибкой.
- Если параметр пропущен, runtime берёт число доступных процессу логических процессоров (при ошибке — 1) и ограничивает его суммой `max` всех групп. При нулевой суммарной вместимости потоков пула нет. Указанное явно число потоков при ненулевой вместимости используется без такого ограничения.
- `[[instance.scheduler]].min` задаёт начальное число инстансов в группе. `max` ограничивает размер группы. Пул не увеличивает группу при поступлении сообщений. Агентский цикл, хуки и отдельные вызовы экспортов модулей обслуживает основной runtime. Вспомогательные потоки ввода-вывода учитываются отдельно.

**Адресация.** `[[instance]].id` именует группу. Каждый запуск получает собственный ID и контекст JS. Runtime выбирает поток по текущей нагрузке. Инстанс остаётся на нём до завершения. При рестарте runtime выдаёт новый ID и снова выбирает поток. Ответ на прежний запрос не попадёт новому инстансу. Инструмент, привязанный к группе с `min = max = 1`, вызывает обработчик текущего запуска и сохраняет его состояние между вызовами. Для обмена между инстансами используйте [каналы](#channel-и-message).

**Ожидание.** Когда инстанс ждёт сообщение, таймер или ответ реестра агентов, поток может выполнить другой инстанс. При возобновлении сохраняются контекст и права вызова. Синхронный геттер вроде `task.status` читается без `await`. Для вычислений в точке входа модуля и внутри одной реакции Promise [нет гарантии переключения](ai/exec-pool.md#42-длинный-js-код). Длинный цикл может задержать соседей и остановку. Цепочки коротких реакций уступают управление между пакетами.

**Завершение.** При штатной остановке runtime отменяет ожидания и отложенные рестарты. Ошибки отдельного запуска обрабатывает политика рестарта группы. При [потере рабочего потока](ai/exec-pool.md#491-отказ-исполнителя) runtime останавливается без автоматического повтора, поскольку часть действий уже могла выполниться.

## Instance и console

| Вызов | Результат | Поведение |
|---|---|---|
| `Instance.getVar(name)` | JS-значение или `undefined` | Читает параметр из конфигурации группы инстансов. TOML-массивы и таблицы доступны как массивы и объекты, даты и время — как строки. |
| `Instance.isRunning()` | `boolean` | Возвращает `false`, когда инстанс получил сигнал остановки. |
| `console.log(...args)` | `undefined` | Преобразует аргументы в строки, соединяет пробелом и пишет одну запись уровня `info`. |

Работающий пример обмена сообщениями и проверки сигнала остановки находится в [examples/project/pp](../examples/project/pp).

<a id="resource-settings"></a>
## Настройки ресурсов

Общий формат TOML и глобальные секции описаны в [config.md](config.md). Здесь остаются параметры ресурсов, для которых ещё готовятся отдельные страницы.

### Хуки инструментов и агентов

Каждая точка подключения — массив таблиц с обязательными полями `module` и `handler`. Последнее поле задаёт имя экспортированной функции. Необязательные `capabilities` и `limits` задаются прямо в таблице хука. По умолчанию используются доступные модулю `console` и `bytes`. Если таймаут не задан и не унаследован, он равен 5 с. По умолчанию `background = false`. Для `before_*` значение `true` запрещено.

| Владелец | Допустимые точки |
|---|---|
| `tool.hooks` | `before_tool`, `after_tool` |
| `agent.task_hooks` | `before_run`, `after_run`, `on_pause`, `on_resume`, `on_cancel`, `before_step`, `after_step`, `before_model`, `after_model`, `before_tool`, `after_tool` |
| `agent.hooks` | Все точки `agent.task_hooks`, а также `before_start`, `after_ready`, `before_delegate`, `after_delegate`, `before_fork`, `after_fork`, `before_dispose`, `after_dispose` |

<a id="config-storage"></a>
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

<a id="config-http"></a>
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

<a id="config-models"></a>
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

<a id="config-tools"></a>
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

- Для локальных целей `handler` — имя экспорта, `input_schema` — путь к [файлу JSON Schema](../examples/config/schemas/lookup.json) относительно каталога TOML. Встроенные схемы запрещены. Схема компилируется при загрузке без сети и может использовать внутренний `$ref`. `context` — массив из `call_id`, `agent_id`, `task_id`, `context_id`, `remaining_ms`, `read_artifact`, `emit`. По умолчанию пуст. Для `sensitive = true` поле `emit` исключается.
- Для MCP имя удалённого инструмента непустое, до 512 байт. Контракт поступает от сервера. `handler`, `input_schema`, `capabilities` и непустой `context` запрещены. Заголовками `mcp-*` управляет транспорт.
- Общие параметры — необязательные `description` и `hooks`, положительные `timeout = "30s"` и `max_concurrent = 4`, `approval` со значениями `default`, `always`, `never`. По умолчанию `default`. Режим `always` требует подтверждения. У агента есть собственные правила подтверждения.
- Значения по умолчанию в `[tool.annotations]` — `read_only = false`, `destructive = true`, `open_world = true`, `sensitive = false`, `expensive = false`. Для инструмента только на чтение признак разрушительной операции не действует.
- Встроенные имена агентов зарезервированы — `request_input`, `artifact_list`, `artifact_info`, `artifact_read`, `artifact_create`, `artifact_publish`, `artifact_delete`, `memory_list`, `memory_get`, `memory_search`, `memory_save`, `memory_update`, `memory_delete`, `memory_relate`.

**Публикация через `[[mcp]]`.** Все пять полей в примере обязательны. `tools` — непустой список уникальных локальных инструментов с объектными аргументами. Повторный экспорт удалённого MCP-инструмента и перенос аргументов в HTTP-заголовки не поддерживаются. Путь фиксированный, без конфликта с маршрутами и статическими префиксами. Для вызова проверяются `view` и `call`.

[Объявления инструментов](../crates/server/src/config/tool.rs) · [Исполнение](../crates/runtime/src/tools/calls.rs) · [Подключения MCP](../crates/runtime/src/tools/mcp/client.rs)

<a id="config-memory"></a>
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

<a id="config-agents"></a>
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

<a id="config-signal"></a>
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
