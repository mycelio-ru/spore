# Canvas

A canvas applies edits in order and returns an immutable [image](image.md) on commit. Enable the `canvas` capability. No TOML resource is needed.

## JS API

Run this in [Hello World](../../getting-started.md). It crops an image, draws a box in the cropped coordinate system and prints `80 40 96`. The last number is the original width.

```js
const pixels = Tensor.fromShape([1, 64, 96, 3], { dtype: "uint8" });
const source = Image.fromTensor(pixels, { layout: "NHWC" });
const canvas = Canvas.builder().setImage(source).build();
canvas.addModifier(new Canvas.CropModifier(8, 12, 80, 40));
canvas.addRectangle(0, 0, canvas.getWidth(), canvas.getHeight());
const outline = canvas.commit();
canvas.addText(4, 4, "Job 7");
const labeled = canvas.commit();
console.log(outline.width, labeled.height, source.width);
```

| Call | Effect |
|---|---|
| `Canvas.builder().setImage(source).build()` | Create a canvas from a required image. |
| `canvas.addModifier(new Canvas.CropModifier(x, y, width, height))` | Crop relative to the current image. Use nonnegative integers for the origin and positive integers for dimensions. |
| `canvas.getWidth()`, `canvas.getHeight()` | Read current dimensions, including previous crops. |
| `canvas.addRectangle(x, y, width, height)` | Draw a white one-pixel outline fully inside the image. |
| `canvas.addText(x, y, text)` | Draw white DejaVu Sans Mono text at a 16-pixel scale. Glyphs extending beyond the image are clipped. |
| `canvas.commit()` | Return an image with the edits so far. Later edits leave previous results unchanged. |

Coordinates start at the upper left. Both drawing calls round fractional coordinates down. A rectangle must have at least one pixel on each axis. A string's origin must be inside the image. Drawing and modifier calls return the canvas for chaining.

## Errors

`TypeError` indicates a missing image, wrong modifier or invalid text argument. `RangeError` indicates invalid dimensions or an out-of-bounds operation. Check `getWidth()` and `getHeight()` after every crop before reusing original coordinates.

## See also

[Media](index.md) · [Image coordinates after letterboxing](image.md#preparing-model-input) · [Annotate a video](../../guides/video-processing.md)
