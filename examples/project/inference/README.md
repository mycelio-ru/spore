# Проверка инференса

Одна локальная ONNX-модель умножает вход `values` типа `float32` и формы `[1, 3]` на два. Именованный выход `doubled` имеет тот же тип и форму. Для CPU и CUDA используется один и тот же файл `model/double.onnx`.

### Получение модели

После клонирования создайте модель из корня репозитория.

```sh
python3 -m venv /tmp/spore-inference-venv
/tmp/spore-inference-venv/bin/python -m pip install onnx
/tmp/spore-inference-venv/bin/python examples/project/inference/prepare_model.py
```

[Скрипт](prepare_model.py) строит граф из одного оператора `Mul`, проверяет его через ONNX Checker и вычисляет эталон `[[2, 4, 6]]` с помощью ONNX ReferenceEvaluator. Для тестов Rust скрипт также создаёт `model/dynamic.onnx`. Эта модель принимает `uint8[batch, 3]` и возвращает два именованных тензора той же формы — `bytes` типа `uint8` и `floats` типа `float32`. Третья модель, `model/pairs.onnx`, используется для проверки отклонения Promise при ошибке оператора ONNX. Она группирует элементы попарно и выдаёт ошибку на входе нечётной длины.

### Проверка CPU-сессии на Rust

Для Linux x86_64 проверена пара `ort = 2.0.0-rc.15` (C API 23) и ONNX Runtime CPU 1.23.2. Из корня репозитория скачайте официальный CPU-архив и оставьте переменную `ORT_DYLIB_PATH` в окружении для последующих команд. [Релиз ONNX Runtime 1.23.2](https://github.com/microsoft/onnxruntime/releases/tag/v1.23.2)

```sh
curl -fL https://github.com/microsoft/onnxruntime/releases/download/v1.23.2/onnxruntime-linux-x64-1.23.2.tgz -o /tmp/onnxruntime-linux-x64-1.23.2.tgz
tar -xzf /tmp/onnxruntime-linux-x64-1.23.2.tgz -C /tmp
export ORT_DYLIB_PATH=/tmp/onnxruntime-linux-x64-1.23.2/lib/libonnxruntime.so.1.23.2
cargo test --locked -p inference
cargo build --locked --release -p inference
```

Тесты проверяют входы с разными шагами, динамический размер батча, имена и типы выходов, ошибки формы и причины ошибок открытия моделей. Можно явно выбрать библиотеку через `ORT_DYLIB_PATH`. По умолчанию в Linux Spore ищет `onnxruntime/lib/libonnxruntime.so.1` относительно своего бинарника, затем `libonnxruntime.so.1.23` рядом с бинарником и в путях системного загрузчика. Полный `cargo test --locked --workspace` использует те же сгенерированные модели и библиотеку.

### Запуск в Spore

CPU-пример и конфигурация NVIDIA используют один и тот же JS-модуль с `Model.get(id)` и `await model.run(tensor)`. [План инференса](../../../docs/ai/inference.md)

Из корня репозитория запустите CPU-проверку:

```sh
cargo run --locked -p spore -- serve --config examples/project/inference/config.toml
```

Два инстанса обращаются к `double_cpu`. Каждый проверяет имя выхода, dtype, форму и значения для плотного входа и несмежного представления столбца. При успехе каждый инстанс выводит две строки и завершается. Несовпадение вызывает ошибку с именем модели и входа. [JS-модуль](src/check.js)

```text
double_cpu/dense: 2, 4, 6
double_cpu/column: 6, -4, 1
```

После вывода результатов остановите сервер по Ctrl+C. Тесты CLI дожидаются результата и отправляют SIGINT. Первый тест выполняет приведённую выше конфигурацию. Второй запускает отдельный процесс с отсутствующей моделью, проверяет ненулевой код выхода и диагностику до старта инстансов, в том числе при `min = 0`.

```sh
cargo test --locked -p spore --test serve cpu_inference_example_checks_both_inputs_in_two_instances -- --exact
cargo test --locked -p spore --test serve model_loading_is_atomic_even_for_idle_groups -- --exact
```

### Проверка реального экспорта YOLO26n на CPU

Отдельная конфигурация вызывает детектор VA на тестовом изображении Ultralytics `bus.jpg`. Для этого прогона нужны следующие два файла. Команды выполняются из корня репозитория. [Проверенный экспорт](https://huggingface.co/josazar/yolo26n-onnx/blob/1c5ae3dbfafce0a5c9f187326dc45e1ceddcfb65/yolo26n.onnx) · [Исходное изображение](https://github.com/ultralytics/ultralytics/blob/v8.4.47/ultralytics/assets/bus.jpg)

```sh
mkdir -p examples/project/inference/model examples/project/inference/asset
curl -fL https://huggingface.co/josazar/yolo26n-onnx/resolve/1c5ae3dbfafce0a5c9f187326dc45e1ceddcfb65/yolo26n.onnx -o examples/project/inference/model/yolo26n.onnx
curl -fL https://raw.githubusercontent.com/ultralytics/ultralytics/v8.4.47/ultralytics/assets/bus.jpg -o examples/project/inference/asset/bus.jpg
sha256sum -c <<'EOF'
5627079e1a5be5aa47a20b8c42bb0350831ea32d51cb38b729744dbeefe5548d  examples/project/inference/model/yolo26n.onnx
c02019c4979c191eb739ddd944445ef408dad5679acab6fd520ef9d434bfbc63  examples/project/inference/asset/bus.jpg
EOF
cargo run --locked -p spore -- serve --config examples/project/inference/yolo.toml
```

Проверенный граф имеет метаданные Ultralytics 8.4.47, `task=detect`, `end2end=True` и классы COCO. Вход `images` имеет тип `float32[1,3,640,640]`. Исходный RGB-кадр размером 810×1080 масштабируется билинейно до 480×640. Слева и справа добавляется по 80 пикселей со значением 114, затем каналы записываются в порядке NCHW с делением на 255. [Эталон LetterBox](https://docs.ultralytics.com/reference/data/augment/#ultralytics.data.augment.LetterBox)

Выход `output0` имеет тип `float32[1,300,6]`. Каждая строка содержит `x1, y1, x2, y2, score, class_id`. Первые четыре значения заданы в пикселях входа модели. Детектор применяет порог уверенности и переводит углы в координаты исходного кадра с учётом полей и масштаба. При пороге 0,5 на CPU обнаружены четыре человека. Скрипт сверяет все четыре рамки с независимым прогоном OpenCV 4.13.0 и Python ONNX Runtime 1.24.4. Допуск для `x, y, width, height` составляет 3 пикселя по каждой компоненте. В проверенном прогоне максимальное расхождение составило 1 пиксель. Набор COCO содержит классы человека, автомобиля и грузовика. Для распознавания номерных знаков понадобится экспорт с соответствующим классом. [Детектор VA](../va/src/lib/ai/yolo.js) · [Форматы выходов Ultralytics](https://docs.ultralytics.com/integrations/onnx/#output-format)

### Запуск на NVIDIA

Для CPU и CUDA используется один бинарник Spore. Провайдер задаётся для каждой модели в TOML.

В готовом архиве `spore-cuda-linux-x86_64.tar.gz` уже есть ONNX Runtime и тестовая модель. После распаковки перейдите в каталог `spore-cuda-linux-x86_64/example` и выполните `../spore serve --config cuda.toml`. Команда `../spore serve` из того же каталога запускает CPU-пример из `config.toml`. Переменная `ORT_DYLIB_PATH` имеет приоритет над библиотекой в архиве.

Для Linux x86_64 подготовьте модель по инструкции выше. Сборка Spore использует `ort` 2.0.0-rc.15 с динамической загрузкой C API 23. Для запуска нужен GPU-архив ONNX Runtime 1.23.2, библиотеки CUDA 12.x и cuDNN 9.x, доступные системному загрузчику. Для режима совместимости CUDA 12.x на Linux NVIDIA указывает минимальную версию драйвера 525.60.13. Выберите драйвер с поддержкой конкретной видеокарты и установленной версии CUDA. [Архивы ONNX Runtime](https://github.com/microsoft/onnxruntime/releases/expanded_assets/v1.23.2) · [Зависимости CUDA-провайдера](https://onnxruntime.ai/docs/execution-providers/CUDA-ExecutionProvider.html#requirements) · [Таблица драйверов NVIDIA](https://docs.nvidia.com/cuda/archive/12.9.1/cuda-toolkit-release-notes/index.html#cuda-driver)

```sh
cargo build --locked --release -p spore
curl -fL https://github.com/microsoft/onnxruntime/releases/download/v1.23.2/onnxruntime-linux-x64-gpu-1.23.2.tgz -o /tmp/onnxruntime-linux-x64-gpu-1.23.2.tgz
tar -xzf /tmp/onnxruntime-linux-x64-gpu-1.23.2.tgz -C /tmp
export ORT_DYLIB_PATH=/tmp/onnxruntime-linux-x64-gpu-1.23.2/lib/libonnxruntime.so.1.23.2
target/release/spore serve --config examples/project/inference/cuda.toml
```

Конфигурация открывает две сессии для одного файла. У `double_gpu` указан `device_id = 0`, первый GPU среди видимых процессу. Оба инстанса должны вывести `dense: 2, 4, 6` и `column: 6, -4, 1` со своим ID. Дождитесь завершения обоих инстансов и нажмите Ctrl+C. Сервер должен завершиться с кодом 0. Назначение оператора `double_values` провайдеру `CUDAExecutionProvider` проверяется по профилю на этапе 2.4.8. [Конфигурация CPU и CUDA](cuda.toml)

Чтобы проверить отказ на отсутствующем устройстве, выполните тест с тем же `ORT_DYLIB_PATH`. Он запрашивает индекс 32767 при `min = 0` и проверяет код выхода и диагностику до запуска JS.

```sh
cargo test --locked -p spore --test serve unavailable_cuda_device_fails_before_an_idle_group_starts -- --exact
```

На Ubuntu 26.04.1 LTS x86_64 с графикой Intel проверены CPU-инференс с обеими поставками ONNX Runtime 1.23.2 и ошибки загрузки CUDA-провайдера.

13 декабря 2026 года на `derelict` проверена NVIDIA GeForce RTX 4080 SUPER, устройство 0. Система — Ubuntu 24.04.3 LTS x86_64, драйвер 580.196.07, CUDA Runtime 12.0 (`libcudart.so.12.0.146`), cuDNN 9.24.0, ONNX Runtime 1.23.2. Команда `../spore serve --config cuda.toml` открыла обе сессии. Оба инстанса сверили имя выхода `doubled`, тип `float32`, форму `[1, 3]` и значения.

| Сессия | Плотный вход | Несмежный срез |
|---|---|---|
| `double_cpu` | `[2, 4, 6]` | `[6, -4, 1]` |
| `double_gpu`, CUDA, `device_id = 0` | `[2, 4, 6]` | `[6, -4, 1]` |

При повторном запуске с профилированием GPU-сессии получены те же значения. Из профиля `onnxruntime_profile__2026-12-13_14-13-44.json` взяты оба события категории `Node` для узла умножения. Модуль проверяет входы последовательно. [Конфигурация](cuda.toml) · [Порядок вызовов](src/check.js)

| Вход | `ts`, мкс | `name` | `args.op_name` | `args.provider` |
|---|---:|---|---|---|
| Плотный | 20680 | `double_values_kernel_time` | `Mul` | `CUDAExecutionProvider` |
| Несмежный срез | 42042 | `double_values_kernel_time` | `Mul` | `CUDAExecutionProvider` |

CUDA Runtime обнаружил одно устройство. При `device_id = 1` у `double_gpu` и `min = 0` в обеих группах ONNX Runtime вернул `Invalid device ID: 1, must be between 0 (inclusive) and 1 (exclusive).` Spore завершился с кодом 1 до запуска инстансов. В диагностике указаны модель `double_gpu`, провайдер CUDA и запрошенный индекс.

#### Приёмка 2.4.7 и 2.4.8 на готовом бинарнике

После генерации моделей создайте на машине сборки небольшой архив и перенесите его на NVIDIA-хост.

```sh
tar -czf target/release/spore-cuda-check.tar.gz -C examples/project serve_check.py -C inference verify_cuda.py model/double-profile.onnx
scp target/release/spore-cuda-check.tar.gz kna@derelict:/tmp/
```

На NVIDIA-хосте выполните команды из каталога ранее распакованного примера. Нужен Python 3 со стандартной библиотекой.

```sh
cd /tmp/spore-cuda-linux-x86_64/example
check_dir=$(mktemp -d)
tar -xzf /tmp/spore-cuda-check.tar.gz -C "$check_dir"
python3 "$check_dir/verify_cuda.py"
```

Скрипт записывает GPU, драйвер, версии CUDA Runtime и cuDNN. Для 2.4.7 он запрашивает число доступных CUDA-устройств и использует его как первый отсутствующий индекс при `min = 0`. Для 2.4.8 он снова запускает `spore serve` с CPU и CUDA. У копии модели для CUDA тот же граф и веса. Добавлено свойство ONNX `ort_config` со значением `{"session_options":{"enable_profiling":1}}`. При `ORT_LOAD_CONFIG_FROM_MODEL=1` ONNX Runtime 1.23.2 сохраняет профиль этой сессии. Скрипт проверяет числовые результаты и два события `double_values_kernel_time` с оператором `Mul` и провайдером `CUDAExecutionProvider`. В конце он выводит путь к архиву с конфигурациями, логами и профилем. [Проверочный скрипт](verify_cuda.py) · [Чтение параметров сессии из модели в ORT 1.23.2](https://github.com/microsoft/onnxruntime/blob/v1.23.2/onnxruntime/core/session/inference_session_utils.cc)
