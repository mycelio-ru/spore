# Image

An image holds immutable RGB pixels. Read its `width` and `height` in pixels and its `format` as `"rgb8"`. The `image` [capability](../index.md#capabilities) also enables [Tensor](../data/tensor.md).

## JS API

Run this in [Hello World](../../getting-started.md) to check the shape of an image converted to a model input. It prints `64 48 1,3,96,96`.

```js
const pixels = Tensor.fromShape([1, 48, 64, 3], { dtype: "uint8" });
const image = Image.fromTensor(pixels, { layout: "NHWC" });
const jpeg = image.encode("jpeg");
const decoded = Image.decode(jpeg);
const input = decoded.toLetterboxTensor(96, 96);
console.log(decoded.width, decoded.height, input.tensor.shape.join(","));
```

| Call | Result |
|---|---|
| `Image.decode(data)` | Decode a JPEG in a `Uint8Array`, such as the result of `await file.read()`. |
| `image.encode("jpeg")` | Return a `Uint8Array` ready for [File.write](../storage/file.md). |
| `Image.fromTensor(tensor, { layout })` | Create an image from a rank-four `uint8` tensor containing one image and three RGB channels. Specify `"NHWC"` or `"NCHW"`. |
| `image.toTensor(options?)` | Return a tensor with the options below. |
| `image.toLetterboxTensor(width, height)` | Return `{ tensor, scale, left, top }` with a normalized, padded tensor and the geometry needed to map coordinates back. |

### Preparing model input

| Option for `toTensor` | Default | Effect |
|---|---|---|
| `layout` | `"NCHW"` | `[1, 3, H, W]`. Use `"NHWC"` for `[1, H, W, 3]`. |
| `dtype` | `"float32"` | Preserve values in the range 0–255. Also accepts `"uint8"`. |
| `width`, `height` | Original size | Positive integer dimensions. Resize with nearest-neighbor sampling. |
| `normalize` | `false` | Divide by 255. Requires `"float32"`. |

Use `toLetterboxTensor` when the model expects a fixed size and you need to preserve the original aspect ratio. It applies bilinear resizing, centers the result on RGB `(114, 114, 114)` padding and divides by 255. The dense result has shape `[1, 3, height, width]`. For a model coordinate `(x, y)`, calculate `(x - left) / scale` and `(y - top) / scale` before drawing on the source.

### Ownership

At the original size, `toTensor({ dtype: "uint8" })` can share pixels in either layout. Changing size or element type creates a dense tensor. In the reverse direction, a contiguous HWC range can share storage, including a slice of whole rows with an offset. Planar data or gaps between rows require packing.

## Errors

`TypeError` indicates an invalid input type, format, layout or normalization option. `RangeError` indicates an invalid shape or size. JPEG coding failures raise `Error`. Check the file format and use positive dimensions.

## See also

[Media](index.md) · [Canvas](canvas.md) · [Local inference](../../guides/inference.md)
