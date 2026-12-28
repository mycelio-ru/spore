# Структура реализации агентов на Rust

Карта к [плану реализации](agent-implementation.md). Номера этапов относятся к разделу 3 плана. В таблицах указаны существующие файлы, будущие компоненты помечены отдельно.

## 1. Границы крейтов

Крейты `llm` и `agent` подключены к runtime. Стрелка показывает направление зависимости Cargo. Схема отражает только связи, важные для агентов.

```text
spore → cli → server → runtime → agent → llm
                         ├────→ llm → spore-http
                         ├────→ inference → tensor
                         └────→ channel, message, volume, database, spore-http
```

| Пакет | Зона ответственности | Зачем эта граница |
|---|---|---|
| [llm](../../crates/llm/src/lib.rs) | Типы запросов и ответов, внешний клиент генерации, протокол провайдера | Один клиент для прямого `Model.chat` и агентского цикла. Тесты крейта проверяют контракт без Boa. [Интеграционный тест](../../crates/runtime/tests/chat.rs) запускает JS и локальный HTTP-сервер. |
| [agent](../../crates/agent/src/lib.rs) | Типы диалога, задачи, событий и результата, лимиты и расчёт окна | Расчёты и разбор ответа проверяются независимо от планировщика. |
| [runtime](../../crates/runtime/Cargo.toml) | Владение ресурсами, очереди, асинхронное исполнение, права, конфигурация, JS и протокольные адаптеры | Здесь уже живут реестры, исполнитель и управление остановкой. Runtime вызывает ядро агента и выполняет запрошенные им действия. |
| [inference](../../crates/inference/src/lib.rs) | Локальные ONNX-сессии | Существующий путь `model.run(tensor)` сохраняется. Объединение моделей выполняет реестр runtime. |
| `http` (сейчас [spore-http](../../crates/spore-http/src/client.rs), [план переименования](plan.md#213-переименование-spore-http-в-http-)) | HTTP-транспорт, ограничения тела и времени, чтение потока частями | Парсинг ответа модели остаётся в `llm`. Возможность потокового чтения нужна также MCP и A2A. |
| [server](../../crates/server/src/server.rs), [cli](../../crates/cli/src/commands/mod.rs) | Запуск сервера, сетевые маршруты, впоследствии интерактивный клиент | Команда `chat` для A2A в плане. Внешний клиент не открывает реестр задач напрямую. |

Оба пакета входят в маску `crates/*` [workspace](../../Cargo.toml). Хуки, политики, MCP и A2A остаются в runtime. Выделение A2A-клиента можно рассмотреть при появлении второго потребителя в CLI.

## 2. Модули новых пакетов

В `lib.rs` каждого пакета собраны модули и экспорты для runtime.

### 2.1. crates/llm/src

| Модуль | Контракт |
|---|---|
| `model.rs` | `MODEL`. Описание модели, возможности, параметры генерации и проверка сочетаний. |
| [message.rs](../../crates/llm/src/message.rs) | `LLM`. Текстовые сообщения и мультимодальные части, проверка возможностей и кодирование для провайдера. |
| [contract.rs](../../crates/llm/src/contract.rs) | `LLM`. Схемы ответа и аргументов, описание функций и проверка полученных вызовов. |
| [chat.rs](../../crates/llm/src/chat.rs) | Подготовка запроса Chat Completions, отправка через HTTP-клиент, повторы, разбор ответа, расход и `ChatError`. |
| [stream.rs](../../crates/llm/src/stream.rs) | Чтение SSE, сборка текста и аргументов вызовов из фрагментов, итоговый ответ. |

### 2.2. crates/agent/src

| Модуль | Контракт |
|---|---|
| [context.rs](../../crates/agent/src/context.rs) | Диалог и режим конкурентности. |
| [task.rs](../../crates/agent/src/task.rs) | Входной запрос, зарегистрированная задача и статусы. |
| [result.rs](../../crates/agent/src/result.rs) | Разбор ответа модели, вызовов инструментов и итога. |
| [event.rs](../../crates/agent/src/event.rs) | События, вложения и зарезервированные имена. |
| [window.rs](../../crates/agent/src/window.rs) | Оценка запроса и сокращение истории. |
| [limits.rs](../../crates/agent/src/limits.rs) | Настройки, значения по умолчанию и проверка ограничений. |

### 2.3. Граница цикла и исполнения

[Исполнитель](../../crates/runtime/src/agents/runner.rs) выбирает допущенную задачу и выполняет шаги в `run_turn` и `run_step`. Для сценария с `check_stock` путь проходит через следующие модули.

1. [Очередь](../../crates/runtime/src/agents/queue.rs) допускает задачу. [Сборщик запроса](../../crates/runtime/src/agents/prompt.rs) учитывает снимок диалога, права и окно.
2. [Адаптер модели](../../crates/runtime/src/agents/model.rs) вызывает `llm`. Крейт `agent` разбирает ответ.
3. [Диспетчер инструментов](../../crates/runtime/src/tools.rs) проверяет и исполняет `check_stock`. Результат с исходным ID вызова поступает в рабочую историю следующего шага.
4. Runtime фиксирует итог и [события](../../crates/runtime/src/agents/events.rs) для читателей. При включённом журнале он сохраняет состояние для [восстановления](../api.md#журнал-незавершённых-вызовов).

## 3. Изменения в crates/runtime/src

### 3.1. Общие механизмы до агентов

| Файлы | Изменение |
|---|---|
| `execution.rs`, `access.rs`, `error.rs` | `EXEC_CTX`, `ACCESS`, `ERRORS`. Дерево отмены, дедлайн и субъект вызова. Проверка операций по ID. Общая форма ошибок и перевод ошибок подсистем. |
| [executor.rs](../../crates/runtime/src/executor.rs), [executor/context.rs](../../crates/runtime/src/executor/context.rs) | `JS_CTX`. Билдер, учёт и освобождение JS-контекстов. |
| `executor/loader.rs`, [executor/jobs.rs](../../crates/runtime/src/executor/jobs.rs), `bindings/mod.rs` | Источники импорта, продолжения вызовов, выбор примитивов до загрузки кода. `BUILTIN` отложен. Для нативного цикла встроенный JS-модуль не требуется. |
| [executor/hooks.rs](../../crates/runtime/src/executor/hooks.rs), [agents/hooks.rs](../../crates/runtime/src/agents/hooks.rs) | `HOOKS`. Цепочки проверок, наблюдатели и вызовы из агентского цикла. |
| `config.rs`, `module.rs`, `access.rs`, `executor/hooks.rs` | Ограничения модулей, роли и привязки хуков. |

В [эксперименте EXEC_CTX](execution-context.md#план-реализации-exec_ctx) нативную часть проверяем в тестах `execution.rs`, привязку продолжений — в `executor/tests/execution.rs` через существующий `executor/tests.rs`. Ненадёжная изоляция блокирует конкурентные обработчики в одном контексте. Последовательные вызовы остаются доступны.

### 3.2. Конфигурация, модели и инструменты

| Файлы | Изменение |
|---|---|
| [config/model.rs](../../crates/runtime/src/config/model.rs), [config/agent.rs](../../crates/runtime/src/config/agent.rs), `tools.rs`, `config.rs` | `CONFIG`. Объявления, проверка ID и ссылок, разделение ONNX и LLM. |
| [models.rs](../../crates/runtime/src/models.rs), `bindings/model.rs` | Реестр ONNX и LLM, доступ из JS. |
| [tools.rs](../../crates/runtime/src/tools.rs), [bindings/tool.rs](../../crates/runtime/src/bindings/tool.rs) | `TOOLS`, `TOOL_ACL`, `TOOL_CTX`. Диспетчер, проверка прав и аргументов, хуки, контекст локального вызова и результат. |
| [`tools/instances.rs`](../../crates/runtime/src/tools/instances.rs), [`executor/jobs.rs`](../../crates/runtime/src/executor/jobs.rs), `instance.rs` | Вызов привязан к текущему `InstanceId`. Очередь обслуживается во время ожидания основного JS-кода. После рестарта запросы предыдущего запуска не пересылаются. |
| [`tools/mcp.rs`](../../crates/runtime/src/tools/mcp.rs), `config/http.rs`, `http.rs` | Публикация выбранных инструментов через Streamable HTTP. [`tools/mcp/client.rs`](../../crates/runtime/src/tools/mcp/client.rs) управляет запросами по Streamable HTTP и stdio. [`tools/mcp/stdio.rs`](../../crates/runtime/src/tools/mcp/stdio.rs) запускает и останавливает дочерние процессы, последовательно обменивается сообщениями и передаёт отмену. Локальный реестр инструментов доступен и без агента. |

### 3.3. Исполнение и хранение

| Файлы | Изменение |
|---|---|
| `agents.rs`, `agents/lifecycle.rs` | `AGENT_LIFE`. `agents::Registry`, создание, fork, связь владельцев, лимиты временных агентов и dispose. Внешняя запись A2A не запускает локальный цикл. |
| `agents/queue.rs`, `agents/runner.rs` | `CONCURRENCY`, `LOOP`. Допуск к выполнению, слоты, обслуживание пауз, исполнение шага, отмена и отбрасывание устаревших ответов. |
| `agents/store.rs`, `agents/events.rs` | Один реестр задач и диалогов в памяти, индексы по агенту, контексту и родителю. Синхронные чтения JS, подписка с позиции и доставка событий после фиксации. |
| [agents/recovery.rs](../../crates/runtime/src/agents/recovery.rs) | `RECOVERY`. При регистрации совместимой задачи или подзадачи runtime сохраняет `created`. При первом запуске записывает `submitted` с номером в очереди и входящим `messageId` для A2A. Перед вызовом инструмента runtime синхронно сохраняет через [recovery/storage.rs](../../crates/runtime/src/agents/recovery/storage.rs) на Volume или в SurrealDB [снимок задачи и предков](../api.md#журнал-незавершённых-вызовов). При запуске `Registry::restore_records` сначала восстанавливает контексты из индекса артефактов, затем восстанавливает задачи. Родители восстанавливаются до потомков. Снимки предков содержат накопленный расход всего поддерева. Для каждого счётчика берётся максимум среди копий. Runtime повторно проверяет права делегирования и восстанавливает очередь исполнителя. [events/input.rs](../../crates/runtime/src/agents/events/input.rs) связывает вопросы с источниками. Сохранённый ответ родителя ждёт завершения делегированных потомков. [events.rs](../../crates/runtime/src/agents/events.rs) восстанавливает фазу, решения и оставшееся время по `expiresAt`. [prompt.rs](../../crates/runtime/src/agents/prompt.rs) сверяет выполненные вызовы с сообщениями модели и продолжает оставшуюся часть шага. [queue.rs](../../crates/runtime/src/agents/queue.rs) возвращает порядок подачи. Неизвестный исход и сохранённые конечные статусы восстанавливаются без исполнения. В записи `Failure` хранятся классы ошибок JS. [SporeError::restore](../../crates/runtime/src/error.rs) сверяет их с допустимым списком и восстанавливает поля из события `error`. |
| [agents/recovery/storage.rs](../../crates/runtime/src/agents/recovery/storage.rs), [retention.rs](../../crates/runtime/src/agents/recovery/retention.rs) | Хранилище журнала на Volume или в SurrealDB и отбор завершённых деревьев задач. |
| [agents/persistence/retention.rs](../../crates/runtime/src/agents/persistence/retention.rs), [retention.surql](../../crates/runtime/src/agents/persistence/retention.surql) | Проверка ссылок на версии артефактов и транзакционная очистка истории задач в системной БД. |
| [agents/artifacts.rs](../../crates/runtime/src/agents/artifacts.rs), [bindings/task/artifact.rs](../../crates/runtime/src/bindings/task/artifact.rs) | `ARTIFACT`. Версии из [JS-билдера](../../crates/runtime/src/bindings/task/artifact/builder.rs) и A2A на Volume, ссылки в журнале. [tool.rs](../../crates/runtime/src/agents/artifacts/tool.rs) сохраняет большие результаты и исполняет [встроенные инструменты артефактов](../api.md#инструменты-управления-артефактами). [tools.rs](../../crates/runtime/src/tools.rs) проверяет права задачи при отборе схем и перед вызовом. [retention.rs](../../crates/runtime/src/agents/artifacts/retention.rs) отвечает за закрепление, ручное удаление и фоновую очистку по сроку и количеству. [persistence/artifacts.rs](../../crates/runtime/src/agents/persistence/artifacts.rs) читает версии для JS и сохраняет закрепление. [delete_artifacts.surql](../../crates/runtime/src/agents/persistence/delete_artifacts.surql) проверяет ссылки и удаляет метаданные одной транзакцией до удаления файлов. При подтверждённом откате `Pending` освобождает файлы и квоту. Для именованного тома с системной БД [pending.rs](../../crates/runtime/src/agents/artifacts/pending.rs) записывает намерение до создания файла. При старте сверяет исход публикации, восстанавливает отставший индекс и удаляет проверенные остатки прерванных записей. [catalog.rs](../../crates/runtime/src/agents/artifacts/catalog.rs) при включённом `persist` атомарно заменяет индекс агента на Volume, восстанавливает версии и проверяет файлы до запуска обработчиков. Индекс перезаписывается синхронно целиком. Для больших реестров предстоит оценить задержки. |
| `bindings/agent.rs`, `bindings/task.rs`, `bindings/event.rs` | Билдеры, обращения по ID, чтение коллекций, ожидание и итераторы. Одна и та же задача доступна через разные представления реестра. |
| `agents.rs`, [agents/a2a.rs](../../crates/runtime/src/agents/a2a.rs), `config/agent.rs` | `DELEGATE`. Общий реестр и допуск задач, исходящий A2A, привязка удалённых ID. [files.rs](../../crates/runtime/src/agents/a2a/files.rs) проверяет адресата, MIME-типы и лимиты, готовит вложения, кодирует и принимает [`Part.data`](../api.md#структурированные-данные-a2a), собирает бинарные результаты и отбирает [опубликованные версии](../api.md#публикация-результатов-по-a2a) для JSON-RPC и SSE. Здесь же создаются и проверяются [временные ссылки](../api.md#защищённые-ссылки-a2a). Билеты хранятся в памяти задачи и не попадают в журнал восстановления. [artifacts/upload.rs](../../crates/runtime/src/agents/artifacts/upload.rs) связывает входные файлы с задачей, учитывает квоту владельца и вычисляет контрольную сумму для повторов. [Публикация](../../crates/runtime/src/config/http/a2a.rs) и [приём RPC](../../crates/runtime/src/agents/a2a/server.rs) через штатный HTTP-диспетчер. Клиент читает [поток SSE](../../crates/runtime/src/agents/a2a/stream.rs) или опрашивает `GetTask`, [очередь runtime](../../crates/runtime/src/agents/runner.rs) обрабатывает `CancelTask` независимо от шага задачи. |
| [databases/migrations.rs](../../crates/runtime/src/databases/migrations.rs) | `MEMORY`. Встроенные миграции SurrealQL и проверка истории [схемы проекта](memory.md#миграции) при открытии системной сессии. |
| [agents/persistence.rs](../../crates/runtime/src/agents/persistence.rs) | `MEMORY`. Регистрация версий `[[agent]]`, [временные агенты и их освобождение](../../crates/runtime/src/agents/lifecycle/persistence.rs), [сохранение явных контекстов](../../crates/runtime/src/agents/persistence/contexts.rs) для инстансов и [обработчиков JS](../../crates/runtime/src/executor.rs), [регистрация задач и подзадач](../../crates/runtime/src/agents/persistence/tasks.rs), [назначение исполнителя](../../crates/runtime/src/agents/persistence/submit.surql), [восстановление дерева задач, очереди и ожиданий](../../crates/runtime/src/agents/persistence/restore.rs), [проверка цепочки временных агентов](../../crates/runtime/src/agents/persistence/restore/temporary.rs), [сборка рабочего запроса по событиям](../../crates/runtime/src/agents/persistence/restore/turn.rs), [публикация и проверка входных версий](../../crates/runtime/src/agents/persistence/artifacts.rs), [транзакция записи версий и событий](../../crates/runtime/src/agents/persistence/artifacts.surql), [пересылка вопросов и применение решения обработчика после восстановления](../../crates/runtime/src/agents/events/input.rs), [старт, паузы, ожидания, каскадная отмена, отказ и завершение цикла](../../crates/runtime/src/agents/persistence/transition.rs) и [транзакция перехода задачи и обновления состояния выполнения](../../crates/runtime/src/agents/persistence/transition.surql), [сверка записей после сбоя](../../crates/runtime/src/agents/persistence/writes.rs), [выборки задач, архивные подписки и снимок диалога](../../crates/runtime/src/agents/persistence/queries.rs). |
| [memory.rs](../../crates/runtime/src/memory.rs), [config/memory.rs](../../crates/runtime/src/config/memory.rs), [bindings/memory.rs](../../crates/runtime/src/bindings/memory.rs) | `MEMORY`. Регистрация ресурсов в системной БД, проверка подключений к агентам, [операции с областями и записями](../../crates/runtime/src/memory/entries.rs) и [доступ из JS](../api.md#memory). |
| В плане — `skill.rs` и соответствующие `config/`, `bindings/` | `SKILLS`. Реестр и источники навыков из Volume. |
| В плане — `metrics/agent.rs`, `metrics.rs`, `agents/runner.rs` | `METRICS`, `DEBUG`. Использовать существующий каталог метрик и трассировку. ID задач оставлять в диагностике. Детальный контракт отложен. |

## 4. Владение и порядок запуска

### 4.1. Подготовка

1. В [config.rs](../../crates/runtime/src/config.rs) разрешить ссылки после чтения всех объявлений. Сохранить путь запуска проектов без агентов.
2. В [Runtime::prepare](../../crates/runtime/src/lib.rs) создать именованные HTTP-клиенты и при необходимости один системный клиент до связывания моделей. Именованные клиенты уже передаются в `load_models`, системный создаётся при первой привязке без `http_client`. Открыть необходимые тома и БД.
3. Собрать реестры моделей, инструментов и привязок хуков. Для инструмента работающего инстанса сохранить ссылку на группу. Фактический запуск выбрать при вызове.
4. Создать локальных агентов, восстановить доступные задачи и индексы. Проверить маршруты MCP и A2A до открытия входящих соединений в [server/http.rs](../../crates/server/src/http.rs).

### 4.2. Работа и остановка

- `PreparedRuntime` владеет реестрами и очередями. JS-обработчики получают доступ к ресурсам через [bindings::Resources](../../crates/runtime/src/bindings/mod.rs).
- [Основной цикл](../../crates/runtime/src/lib.rs) обслуживает агентов вместе с HTTP и инстансами. Персистентные агенты удерживают процесс до остановки.
- Один владелец применяет переходы задачи. Перед ожиданием сети, JS или диска освобождаем заимствование реестра. Завершение сопоставляем с задачей, попыткой исполнения и соответствующим `requestId` или `callId`. При паузе освобождаем слот. При восстановлении неизвестный исход внешнего действия обрабатываем по [правилам восстановления](agent.md#восстановление-выполнения).
- При остановке закрыть приём работы, передать отмену дочерним исполнениям, завершить запись состояния и освободить обработчики до закрытия их ресурсов. Проверить штатную остановку и выход при ошибке. Проект без агентов должен завершаться по прежним условиям.

## 5. Этапы, тесты и примеры

Основные сценарии расположены в [tasks.rs](../../crates/runtime/tests/tasks.rs), [agent_config.rs](../../crates/runtime/tests/agent_config.rs), [tools.rs](../../crates/runtime/tests/tools.rs) и [тестах HTTP](../../crates/server/src/http). Тесты отдельных переходов живут рядом с кодом. Для `TEST` сохраняем [отдельный план](testing.md).

| Этап | Компоненты и места проверок | Критерий готовности |
|---|---|---|
| До агентов | `runtime/src/executor/tests.rs`, `executor/tests/execution.rs`, `runtime/tests/config.rs`, тесты хуков и инстансов | Проверена изоляция A/B/C либо зафиксировано ограничение на конкурентные вызовы. Остановка без Instance, один afterReady за запуск. |
| 3.1 | `runtime/tests/chat.rs`, `runtime/src/agents/runner.rs`, `runtime/tests/tasks.rs` | ONNX работает как прежде. Прямой chat, JSON и один check_stock с корректным итогом и без обязательной подписки. Агент без HTTP-сервера удерживает процесс до остановки. |
| 3.2 | `spore-http/src/client.rs`, `llm/src/stream.rs`, `agents/queue.rs`, `agents/events.rs`, `agent/src/limits.rs` | SSE читается при разделении события между блоками. Уточнение продолжает задачу. Медленный подписчик, лимит и отмена изолированы. |
| 3.3 | `tools/`, `executor/hooks.rs`, `agents/recovery.rs`, `server/src/http/` | Локальный и внешний вызовы проходят проверки. Запрет исключает действие. Сбой наблюдателя или перезапуск после действия не вызывает опасного повтора. |
| 3.4 | `agents.rs`, `agents/a2a.rs`, `server/src/http/` | Локальное и внешнее делегирование, общий бюджет, отмена дерева и освобождение временных агентов. |
| 3.5 (P0) | `memory.rs`, биндинги и тестовая SurrealDB | Доступны именованные ресурсы и подключения к задачам. Далее проверить перенос знаний в новый диалог и изоляцию пользователей. |
| 3.5 (план P2) | `skill.rs`, биндинги и тестовые тома | Активация навыка не расширяет доступ к инструментам. |

Первый сквозной пример в `examples/project/agent/` содержит `config.toml`, модуль запуска и модуль инструмента чтения. Тестовые ответы провайдера хранить в `crates/llm/tests/fixtures/`. Автоматические проверки используют локальный сервер, сверка с vLLM выполняется отдельно. Этапы 3.2–3.5 расширяют этот пример по [чеклисту](agent-implementation.md#3-сквозные-примеры-и-этапы).
