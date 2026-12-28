# Одноразовый запуск агента из JavaScript

В [конфигурации](config.toml) объявлены модель и группа инстансов. В [main.js](main.js) инстанс создаёт агента через `Agent.builder()`, регистрирует задачу и ждёт её завершения. После `dispose()` результат остаётся доступен через `task.result`. Ожидаемый вывод — `Minutes 120`. Проект завершается сам.

Для [локальной Qwen](../llm/README.md#локальная-qwen-через-vllm) выполните из корня репозитория

```sh
docker compose -f examples/compose.yaml up -d --wait vllm
cargo run -p spore -- --config examples/project/agent/config.toml serve
```

В режиме `strict` инстансу нужны возможность JS `agent` и право `run` на выбранную модель. Параметры для облачной модели задавайте только в приватной копии проекта. Пример проверен в Alibaba Model Studio с `qwen3.7-flash`.

Проверка с тестовым HTTP-сервером без загрузки модели

```sh
cargo test -p runtime --test chat standalone_agent_finishes_without_configured_agents
```

## Общая память после перезапуска

В [memory.toml](memory.toml) поддержка и диспетчер подключены к общей области `team`. Поддержка может записывать сведения, диспетчер только читает их. [Скрипт](memory.js) регистрирует задачу для доступа к памяти агента, а после работы отменяет её. Вызовов модели нет. Для персональных данных используйте [область пользователя](../../../docs/ai/memory.md#пример-проекта-с-surrealdb).

Из корня репозитория запустите отдельный [тестовый сервер](../database/compose.yaml) на свободном порту 18000. В той же оболочке создайте пользователя БД для Spore. Каждая команда SurrealQL должна вернуть `OK`.

```bash
export SPORE_DB_TEST_PORT=18000
export SPORE_DB_TEST_PASSWORD="$(openssl rand -hex 32)"
export SPORE_DB_TEST_USER=probe
export SPORE_DB_TEST_EDITOR_PASSWORD="$(openssl rand -hex 32)"
docker compose -p spore-agent-memory -f examples/project/database/compose.yaml up -d --wait
curl -fsS -K - -H 'Accept: application/json' "http://127.0.0.1:$SPORE_DB_TEST_PORT/sql" <<EOF
user = "root:$SPORE_DB_TEST_PASSWORD"
data = "DEFINE NAMESPACE examples; USE NS examples; DEFINE DATABASE agent; USE DB agent; DEFINE USER probe ON DATABASE PASSWORD '$SPORE_DB_TEST_EDITOR_PASSWORD' ROLES EDITOR;"
EOF
```

Запустите Spore дважды, оставив SurrealDB запущенной между вызовами.

```bash
cargo run -p spore -- --config examples/project/agent/memory.toml serve
```

1. При первом запуске появится `Saved <contextId>`. После `Instance completed` нажмите Ctrl+C. Именованные агенты остаются активны до остановки процесса.
2. При втором запуске ожидается `Recalled <другой contextId> 09:00-17:00 UTC`. Диспетчер читает запись в новом диалоге. После `Instance completed` снова нажмите Ctrl+C.
3. Удалите тестовый контейнер командой ниже и повторите запуск Spore до очистки переменных окружения. Ожидается ошибка `runtime.database: connection failed` до запуска JS. Тестовый сервер хранит данные в оперативной памяти и теряет их при остановке.

```bash
docker compose -p spore-agent-memory -f examples/project/database/compose.yaml down
cargo run -p spore -- --config examples/project/agent/memory.toml serve
unset SPORE_DB_TEST_PORT SPORE_DB_TEST_PASSWORD SPORE_DB_TEST_USER SPORE_DB_TEST_EDITOR_PASSWORD
```
