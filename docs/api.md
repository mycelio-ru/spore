# JS API Spore

Каждый инстанс выполняет JS-модуль в собственном контексте. Рантайм регистрирует глобальные имена из таблицы. Ими можно пользоваться без импорта. Объекты тома, файла, канала, сообщения и кадра модуль получает во время выполнения. [Регистрация биндингов](../crates/runtime/src/bindings/mod.rs)

| Глобальное имя | Точка входа | Назначение |
|---|---|---|
| `Volume` | `Volume.get(id)` | Класс со статическим методом выбора тома. Экземпляр предоставляет `get` и `find`. |
| `Image` | `Image.decode(bytes)` | Декодирование JPEG в кадр RGB8. |
| `Canvas` | `Canvas.builder()` | Обрезка кадра. |
| `Codec` | `Codec.marshal(value)`, `Codec.unmarshal(bytes)` | Синхронное преобразование метаданных в JSON в UTF-8 и обратно. |
| `Bytes` | `Bytes.copyFrom(view)` | Неизменяемый буфер байтов. |
| `Channel` | `Channel.get(id)` | Доступ к каналу обмена сообщениями. |
| `Message` | `Message.builder()` | Создание сообщения для отправки в канал. |
| `Instance` | `Instance.getVar(name)`, `Instance.isRunning()` | Параметры и сигнал остановки текущего инстанса. |
| `console` | `console.log(...args)` | Запись строки в журнал рантайма. |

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

## Image и Canvas

`Image.decode(uint8Array)` синхронно создаёт кадр из JPEG. Свойства `width`, `height` и `format` доступны для чтения. Метод `image.encode("jpeg")` возвращает `Uint8Array`, пригодный для записи через `file.write()`. Он доступен и у кадра, полученного через канал.

```js
const canvas = Canvas.builder().setImage(image).build();
const cropped = canvas.addModifier(new Canvas.CropModifier(x, y, width, height)).commit();
```

Координаты — целые числа от нуля, размеры — положительные целые числа в пикселях. Каждая обрезка задаётся относительно результата предыдущей. Выход за его границы вызывает `RangeError`. Метод `commit()` возвращает неизменяемый `Image`. [Пример cropper](../examples/cropper/README.md)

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

## Channel и Message

Канал объявляется через `[[channel]]`. Отправитель и получатель выбирают его по одному ID. [Биндинг Channel](../crates/runtime/src/bindings/channel.rs) · [Биндинг Message](../crates/runtime/src/bindings/message.rs)

| Вызов | Результат | Поведение |
|---|---|---|
| `Channel.get(id)` | Объект канала | Синхронно выбирает настроенный канал. Неизвестный ID вызывает `ReferenceError`. |
| `Message.builder()` | Builder | Создаёт builder с пустым набором полей. |
| `builder.setField(name, value)` | Тот же builder | Привязывает `Bytes` или нативный `Image` к строковому имени. Повторный вызов заменяет поле builder. Недопустимый аргумент синхронно вызывает `TypeError`. |
| `builder.build()` | Сообщение | Фиксирует набор именованных полей и удерживает ссылки на их ресурсы. |
| `message.getField(name)` | `Bytes`, `Image` или `undefined` | Возвращает локальную обёртку над теми же байтами или пикселями. Для отсутствующего имени возвращает `undefined`. |
| `channel.send(message)` | `Promise<void>` | Отправляет собранное сообщение. При заполненном буфере с политикой `block` ждёт свободного места. При нулевой ёмкости ждёт передачи читателю. |
| `channel.recv()` | `Promise<Message>` | Получает сообщение, при необходимости ожидая отправителя. |
| `channel.tryRecv()` | Сообщение или `undefined` | Синхронно забирает доступное сообщение. |

Именованные поля доставляются вместе через `recv()` и `tryRecv()`. Сообщение занимает одно место в буфере независимо от числа полей. Его можно пересылать без вызова `Codec`: байты и пиксели остаются в тех же хранилищах. При вытеснении или отмене ожидающей отправки канал освобождает свои ссылки на все поля. [План Channel](ai/channel.md)

После завершения отправителя сообщение сохраняется в очереди. Повторная отправка использует те же поля. Для передачи экземпляра класса модуль явно кодирует его состояние и восстанавливает его у получателя. [Пример VA](../examples/va/src/lib/vehicle/message.js)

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

Работающий пример обмена сообщениями и проверки сигнала остановки находится в [examples/pp](../examples/pp).
