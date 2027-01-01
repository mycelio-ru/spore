# Tensor

A tensor is an immutable multidimensional array on the CPU. Use the `tensor` [capability](../index.md#capabilities) to prepare numeric input or inspect model results.

## JS API

Try this example in [Hello World](../../getting-started.md). It keeps the last two columns of a two-row matrix and reads them column by column.

```js
const values = new Uint8Array([0, 1, 2, 3, 4, 5]);
const matrix = Tensor.fromTypedArray(values, [2, 3]);
const columns = matrix.slice([[0, 2], [1, 3]]);
const flat = columns.transpose([1, 0]).reshape([4]);
console.log(flat.toTypedArray().join(","));
```

The slice contains rows `[1, 2]` and `[4, 5]`. Transposing exchanges the rows and columns. The output is `1,4,2,5`.

| Signature | Result |
|---|---|
| `Tensor.fromShape(shape, options?)` | A zero-filled tensor. `options.dtype` defaults to `"float32"` and also accepts `"uint8"`. |
| `Tensor.fromTypedArray(values, shape)` | A copy of the visible range of a `Float32Array` or `Uint8Array`, with the corresponding type. |
| `tensor.shape`, `tensor.dtype` | Read-only dimensions and element type. Each read of `shape` returns a fresh array. |
| `tensor.slice(ranges)` | A view using one `[start, end]` per axis, with `end` excluded. |
| `tensor.transpose(axes)` | A view whose output axis `i` uses input axis `axes[i]`. List every axis once, starting at zero. |
| `tensor.reshape(shape)` | A tensor with the same element count in logical row-major order. |
| `tensor.toTypedArray()` | An independent `Float32Array` or `Uint8Array` in row-major order. |

### Shape and ownership

Supply an array of nonnegative integer dimensions. Their product must equal the element count. An empty shape `[]` holds one scalar. A zero dimension gives an empty tensor, for example `Tensor.fromShape([2, 0])`.

Slicing and transposing share storage. A small slice can keep a large input alive. Reshaping may copy elements when the current view cannot represent the new layout directly.

## Errors

- `TypeError` indicates an unsupported type, such as a `Float64Array` or an unknown `dtype`. Convert the input explicitly.
- `RangeError` indicates invalid dimensions, element count, slice bounds or axis order. Compare `tensor.shape` with the requested layout.

## See also

[Data representations](index.md) · [CPU inference](../../guides/inference.md) · [Database vectors](../storage/database-value.md#vectors)
