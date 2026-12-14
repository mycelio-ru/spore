# Модели в примерах Spore

| Файл | Где используется | Происхождение и лицензия |
|---|---|---|
| `double.onnx` | `../../examples/project/inference`, проверка умножения на два на CPU и CUDA | Генерируется в Spore. Лицензия для публикации — Apache-2.0. |
| `double-profile.onnx` | `../../examples/project/inference`, проверка выполнения `Mul` на GPU по профилю | Тот же граф Spore с метаданными профилирования. Лицензия для публикации — Apache-2.0. |
| `dynamic.onnx` | Тесты инференса и JS-биндингов, динамический размер входа и два выхода | Генерируется в Spore. Лицензия для публикации — Apache-2.0. |
| `pairs.onnx` | Тест JS-биндингов, обработка ошибки `Reshape` | Генерируется в Spore. Лицензия для публикации — Apache-2.0. |
| `yolo26n.onnx` | `../../examples/project/simple-va` и `../../examples/project/inference`. То же имя объявлено в `../../examples/project/va`. | Экспорт `josazar/yolo26n-onnx`. В карточке экспорта указана Apache-2.0, в самом файле и у Ultralytics — AGPL-3.0. |
| `fastreid.onnx` | Повторная идентификация людей в `../../examples/project/va`. Под этим локальным именем загружается Youtu ReID. Вход `[N,3,256,128]`, выход `[N,768,1,1]`. | Tencent Youtu Lab, экспорт из OpenCV Zoo. Для файлов модели указана Apache-2.0. [Карточка OpenCV](https://huggingface.co/opencv/person_reid_youtureid/blob/b7bb1eda63dd4035eb7fa48d13d31b818877fc1a/README.md) |
| `vehiclereid.onnx` | Повторная идентификация автомобилей в `../../examples/project/va`. Вход `[N,3,256,256]`, выход — нормализованный эмбеддинг `[N,512]`. | CLIP-ReID ViT-B/16, обучен на VeRi-776. Автор ONNX-экспорта указывает MIT. [Карточка CLIP-ReID](https://huggingface.co/occurra/vehicle_vit_clip_reid/blob/44e911547f3949c621091ef44305a1f8dcbea4e3/README.md) |
| `paddleocr.onnx` | Распознавание одной строки на вырезанном номерном знаке в `../../examples/project/va`. Вход `[N,3,48,W]`, выход `[N,T,519]`. Для декодирования CTC используется словарь в соседнем `paddleocr.yml`. | Восточнославянская модель PP-OCRv5 mobile от PaddlePaddle. В карточке указана Apache-2.0. [Карточка PaddleOCR](https://huggingface.co/PaddlePaddle/eslav_PP-OCRv5_mobile_rec_onnx/tree/9a32171fc5718746875e1a261818884517975013) |

Четыре тестовых графа создаются из операций ONNX и констант без сторонних обученных весов. Для их публикации выбрана Apache-2.0. В каждый каталог модели входит полный текст лицензии. [Генератор тестовых графов](../../examples/project/inference/prepare_model.py)

Конфигурация VA читает модели из общего каталога `examples/asset/model/`. JS-обработчики ReID и OCR пока остаются заготовками. Начальная схема VA задаёт 512 координат для поля `detection.embedding` и его индекса HNSW. Если в базе уже применена схема на 2048 координат, повторный запуск `00_init.sql` сохранит старые определения. Для такой базы потребуется отдельно пересчитать эмбеддинги из изображений и перестроить индекс. [Конфигурация VA](../../examples/project/va/config.toml) · [Начальная схема](../../examples/project/va/asset/migrations/00_init.sql)

Для YOLO проверен файл с SHA-256 `5627079e1a5be5aa47a20b8c42bb0350831ea32d51cb38b729744dbeefe5548d`. Пометка Apache-2.0 в карточке стороннего экспорта сама по себе не подтверждает право распространять веса под этой лицензией. Для примеров закреплены исходная ревизия и хеш файла. При публикации собственной копии нужно учитывать условия Ultralytics для этих весов. [Скрипт загрузки](../../examples/project/simple-va/prepare.sh) · [Карточка закреплённой ревизии экспорта](https://huggingface.co/josazar/yolo26n-onnx/blob/1c5ae3dbfafce0a5c9f187326dc45e1ceddcfb65/README.md) · [Официальная карточка YOLO26](https://huggingface.co/Ultralytics/YOLO26) · [Условия Ultralytics](https://www.ultralytics.com/license)

## Размещение на Hugging Face

В репозитории моделей `mycelio/spore` каждая модель занимает каталог верхнего уровня по схеме `mycelio/spore/<model>/`. Основной файл и его варианты лежат рядом. Исходный checkpoint PyTorch (`.pt`) добавляем при наличии, если условия лицензии допускают его распространение. [Загрузка файлов в подкаталог Hugging Face](https://huggingface.co/docs/huggingface_hub/guides/upload)

В каждом каталоге `README.md` описывает назначение модели, происхождение весов и различия между вариантами. В `LICENSE` хранится текст лицензии модели. Пример раскладки после уточнения прав на публикацию:

```text
mycelio/spore/
├── double/
│   ├── README.md
│   ├── LICENSE
│   ├── SHA256SUMS
│   ├── double.onnx
│   └── double-profile.onnx
└── yolo26n/
    ├── README.md
    ├── LICENSE
    ├── yolo26n.onnx
    └── yolo26n.pt           # при наличии исходного checkpoint и прав на публикацию
```

`double-profile.onnx` лежит в `double/`, поскольку это тот же граф с включённым профилированием. Для самостоятельных графов `dynamic.onnx` и `pairs.onnx` предусмотрены каталоги `dynamic/` и `pairs/`, каждый со своими `README.md` и `LICENSE`.

Из корня репозитория запустите `./examples/asset/model/download.sh`. Скрипт загружает восемь ONNX-файлов и словарь OCR в `examples/asset/model/` (всего около 449 МиБ). Четыре тестовых графа берутся из `mycelio/spore`, остальные файлы — из закреплённых ревизий публичных репозиториев авторов экспорта. Для каждого файла проверяется SHA-256. При повторном запуске скачиваются только отсутствующие файлы и файлы с другой контрольной суммой. [Скрипт загрузки](../../examples/asset/model/download.sh)

Четыре тестовых файла опубликованы под Apache-2.0 в каталогах `double/`, `dynamic/` и `pairs/`. Для загрузки на Jetson закреплена ревизия `b987b70f78e00fcd380e113b93d821eddde213b8`. Обе модели для проверки инференса доступны по прямым HTTPS-ссылкам. После скачивания сверьте файлы по `SHA256SUMS`. [Ревизия моделей](https://huggingface.co/mycelio/spore/tree/b987b70f78e00fcd380e113b93d821eddde213b8) · [double.onnx](https://huggingface.co/mycelio/spore/resolve/b987b70f78e00fcd380e113b93d821eddde213b8/double/double.onnx) · [double-profile.onnx](https://huggingface.co/mycelio/spore/resolve/b987b70f78e00fcd380e113b93d821eddde213b8/double/double-profile.onnx) · [SHA256SUMS](https://huggingface.co/mycelio/spore/resolve/b987b70f78e00fcd380e113b93d821eddde213b8/double/SHA256SUMS)
