# Проверка остатка товара A-17

Оба примера используют один обработчик [inventory.js](inventory.js). Команды ниже выполняйте из корня репозитория.

## Локальная Qwen через vLLM

В [общем Compose](../../compose.yaml) есть отдельный сервис `vllm` для CPU x86-64. Он обслуживает [Qwen2.5-1.5B-Instruct](https://huggingface.co/Qwen/Qwen2.5-1.5B-Instruct) под именем `Qwen`. Для вызова функций включён [парсер Hermes](https://docs.vllm.ai/en/stable/features/tool_calling/#qwen-models). Окно составляет 4096 токенов.

```sh
docker compose -f examples/compose.yaml up -d --wait vllm
curl -fsS http://127.0.0.1:8001/v1/models
```

Первый запуск скачивает образ и веса модели. Кэш Hugging Face хранится в именованном томе `spore_vllm-cache`. За загрузкой можно следить в другом терминале через `docker compose -f examples/compose.yaml logs -f vllm`. Чтобы остановить только модель и сохранить кэш, выполните `docker compose -f examples/compose.yaml stop vllm`.

Оба TOML-файла используют `http://127.0.0.1:8001/v1/`. При смене порта через `SPORE_VLLM_PORT` исправьте также `base_url` в выбранном примере. Для облачной проверки скопируйте каталог в исключённую из Git директорию `.tmp`, ограничьте доступ к копии и задайте `base_url`, `model` и `api_key` только в ней.

## Агентский цикл

[agent.toml](agent.toml) объявляет агента `stock_assistant` и разрешает ему один вызов `check_stock`. Запуск делает до двух запросов к модели. Повторы и перезапуск инстанса отключены. По умолчанию включён SSE. Для обычного ответа измените `stream` на `false`.

```sh
cargo run -p spore -- --config examples/project/llm/agent.toml serve
```

[agent.js](agent.js) регистрирует задачу, запускает её и ждёт результат через `task.wait()`. После завершения код сверяет идентификаторы вызова и результата, количество шагов, число итоговых событий и ответ модели с данными склада. При успехе приложение отправляет `final` в канал `result` и выводит `Agent stock A-17 37`. Агент остаётся доступен до остановки сервера через Ctrl+C.

Для проверки без внешней модели запустите следующий тест. Локальный сервер передаёт аргументы функции в двух фрагментах SSE. Тест проверяет авторизацию на обоих шагах, исходный `tool_call_id` и количество товара в запросе продолжения.

```sh
cargo test -p runtime --test chat stock_agent_example_round_trips_streamed_tool_calls
```

## Прямые вызовы model.chat и Tool.get

Для [config.toml](config.toml) нужен сервер с поддержкой вызова функций и режима `json_object`. Запустите из корня репозитория.

```sh
cargo run -p spore -- --config examples/project/llm/config.toml serve
```

[main.js](main.js) делает до двух запросов. Первый должен вернуть один вызов `check_stock` для артикула `A-17`. [inventory.js](inventory.js) возвращает остаток из тестовой таблицы. Второй запрос передаёт модели полученное значение и исходный ID вызова. Пример сверяет JSON с данными инструмента и при успехе выводит `Stock A-17 37`. Повторы запросов и перезапуск инстанса отключены.

Это прямые вызовы из JS без агентского цикла. Для проверки без внешней модели запустите `cargo test -p runtime --test chat stock_example_round_trips_a_registered_tool`.
