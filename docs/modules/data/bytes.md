# Bytes

Use `Bytes` to hold binary data that must stay unchanged when you reuse a JavaScript array. Enable the `bytes` [capability](../index.md#capabilities) if your module restricts its APIs.

## JS API

Replace the entry file in [Hello World](../../getting-started.md) with this example. It prints `2 20,30`.

```js
const input = new Uint8Array([10, 20, 30]);
const bytes = Bytes.copyFrom(input.subarray(1));
input.fill(0);
const copy = bytes.toUint8Array();
copy[0] = 99;
console.log(bytes.byteLength, bytes.toUint8Array().join(","));
```

| Signature | Result |
|---|---|
| `Bytes.copyFrom(view)` | A new immutable buffer. The required `Uint8Array` supplies only its visible range, including any byte offset. |
| `bytes.byteLength` | Read-only number of bytes. An empty buffer has length zero. |
| `bytes.toUint8Array()` | A fresh mutable copy on every call. |

### Resource ownership

Both conversions copy data. When [HTTP](../network/http-server.md) already supplies `request.body` as `Bytes`, pass it directly to `Codec.unmarshal` or store it in a message. Convert to a mutable array only when editing bytes or calling an API that requires one.

## Errors

`copyFrom` throws `TypeError` for an incompatible argument. If you have an `ArrayBuffer`, create a `Uint8Array` view over the desired range first. For an existing `Bytes`, use the buffer directly.

## See also

[Data representations](index.md) · [Codec](codec.md) · [File](../storage/file.md) · [Message](../messaging/message.md)
