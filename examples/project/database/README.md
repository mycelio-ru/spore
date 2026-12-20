# Внешняя SurrealDB

В [config.toml](config.toml) объявлены две именованные базы на одном сервере. ID `vehicles` указывает на `va/registry`, а `audit` — на `va/events`. Каждая пара `username_env` и `password_env` задаёт имена переменных окружения для своей базы. Если сервер допускает доступ без авторизации, оба поля можно опустить. Для пропущенных `namespace` и `database` используется значение `spore`.

Разбор этого конфига можно проверить из корня workspace командой `cargo test --locked -p server --test config loads_named_databases_from_the_external_example`. Она работает и при остановленном сервере. Рантайм открывает обе сессии до запуска JS-инстансов.

## Проверка Rust SDK и Boa с сервером

Интеграционные тесты этапов 2.5.1.1, 2.5.1.3 и 2.5.1.4 запускаются против отдельного сервера в Docker Compose. Образ сервера — `surrealdb/surrealdb:v4.1.0`, версия SDK — `4.1.0`, включены Cargo features `protocol-ws`, `protocol-http` и `rustls`. Пример использует `ws://127.0.0.1:18000`. Сервер хранит тестовые данные в оперативной памяти.

Выполнить из корня workspace в одной оболочке с доступом к Docker. Для выбора другого локального порта задать `SPORE_DB_TEST_PORT` до запуска контейнера. Тест метрик читает номер порта из окружения даже при выборе стандартного порта.

```bash
export SPORE_DB_TEST_PASSWORD="$(openssl rand -hex 32)"
export SPORE_DB_TEST_PORT="${SPORE_DB_TEST_PORT:-18000}"
docker compose -f examples/project/database/compose.yaml up -d --wait
cargo test --locked -p database --test external -- --ignored
cargo test --locked -p runtime --test entity_metrics database_metrics -- --ignored
cargo test --locked -p spore --test serve boa_database -- --ignored
```

Пять тестов Rust создают изолированные базы в namespace `spore_probe`. В каждой базе свой пользователь `probe` с ролью `EDITOR`.

| Тест | Что проверяет |
|---|---|
| `external_va_migration` | Повторное применение миграции VA, проверка типов полей, HNSW размерности 512 и чтение разных записей с одинаковым ID из двух баз. |
| `native_queries_and_parameters` | Сохранение и чтение бинарного поля, вложенные параметры, ID и значения по умолчанию, порядок результатов, индекс ошибки и откат транзакции. Плотный тензор, несмежный срез и упакованный float32 находят одну и ту же запись через HNSW. |
| `external_open_errors` | Неверный пароль, отказ соединения и истечение времени ожидания WebSocket при открытии. |
| `lost_create_confirmation` | TCP-прокси пропускает запись и разрывает соединение до доставки ответа. Клиент сообщает о неизвестном результате записи. Отдельная сессия находит одну запись. |
| `create_response_deadline` | Прокси удерживает ответ до истечения времени ожидания. Клиент получает ошибку с причиной `Timeout`, а отдельная сессия подтверждает запись. |

`boa_database_reconnect_and_stop` обрывает соединение через локальный TCP-прокси и проверяет повторную подписку, выход по SIGINT и откат незавершённой транзакции. Тест `boa_database_external_contract` запускает `spore serve` с двумя инстансами, двумя именованными базами и временным томом. Он проверяет операции SDK через JS, поиск HNSW, передачу байтов, авторизацию с refresh-токеном, транзакции, live-уведомления и восстановление дампа в отдельной базе. [JS-сценарий](../../../crates/spore/tests/fixtures/database/client.js) · [Каталог вызовов](../../../docs/api.md#database)

[Тест метрик](../../../crates/runtime/tests/entity_metrics.rs) проверяет счётчики запросов и операций при открытии сессий, отмене транзакции, ошибке запроса и остановке инстанса.

Проверку владения буфером и валидации векторов можно запустить отдельно командой `cargo test --locked -p database --lib`. [Миграция VA](../va/asset/migrations/00_init.sql) · [Интеграционные тесты](../../../crates/database/tests/external.rs)

Завершение проверки освобождает порт и удаляет тестовые базы вместе с контейнером.

```bash
docker compose -f examples/project/database/compose.yaml down
unset SPORE_DB_TEST_PASSWORD SPORE_DB_TEST_PORT
```
