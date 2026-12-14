# Media

Пример к [этапу 2.2](../../../docs/ai/media.md). Spore запускается на хосте. Инстанс `camera` читает кадры из камеры через Grabber, а `publisher` получает их из канала `frames` и передаёт через Recorder в MediaMTX. Канал вмещает пять кадров и при заполнении приостанавливает отправителя. При конце входного файла пустое сообщение завершает публикацию.

## Конечный пример с файлами

В [file.toml](file.toml) те же два JS-модуля читают `input.mkv` и записывают `output.mkv`. Имена файлов отсчитываются от рабочего каталога Spore. Для собственного ролика положите входной файл в каталог запуска и выберите свободное имя выхода. Канал вмещает один кадр. Параметр `consumer_delay_ms = 80` замедляет запись, чтобы проверить ожидание свободного места.

Для воспроизводимой проверки из корня репозитория выполните

```sh
cargo build --locked -p spore
python3 examples/project/media/check_file.py target/debug/spore
```

Скрипту нужны Python 3, FFmpeg и ffprobe. В новом временном каталоге он создаёт эталонный ролик с 24 различимыми кадрами, запускает `spore serve --config file.toml`, затем декодирует и сопоставляет кадры входа и выхода с допуском на потери H.264. После проверки временный каталог удаляется.

## Запуск MediaMTX

Из каталога `examples/project/media` выполните

```sh
docker compose up -d
docker compose logs -f mediamtx
```

MediaMTX принимает публикацию по RTSP поверх TCP на порту 8554 локального хоста. Сервер можно запустить до подключения камеры. Поток `/spore` появится, когда Recorder начнёт публикацию. [Compose](compose.yaml) · [Инструкция MediaMTX](https://github.com/bluenviron/mediamtx/blob/main/docs/1-kickoff/2-install.md)

## Запуск Spore

Для стандартного источника `rtsp://127.0.0.1:8554/camera` запустите `cargo run -p spore -- serve --config config.toml`. Для другого источника используйте локальную конфигурацию.

1. Скопируйте шаблон командой `cp config.toml config.local.toml`.
2. В `config.local.toml` задайте `camera_url` для инстанса `camera`. Для проверки на коротком видео можно указать абсолютный путь к файлу. Локальная конфигурация исключена из Git.
3. Из того же каталога запустите `cargo run -p spore -- serve --config config.local.toml`.
4. Во время публикации откройте поток командой `ffplay -rtsp_transport tcp rtsp://127.0.0.1:8554/spore`.

Чтобы завершить проверку, остановите Spore и выполните `docker compose down`.
