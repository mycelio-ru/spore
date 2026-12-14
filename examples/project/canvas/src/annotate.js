function randomInt(min, max) {
    return min + Math.floor(Math.random() * (max - min + 1));
}

function integerVar(name, minimum) {
    const value = Instance.getVar(name);
    if (!Number.isSafeInteger(value) || value < minimum) {
        throw new Error(`${name} must be an integer >= ${minimum}`);
    }
    return value;
}

const frames = Channel.get("frames");
try {
    const repetitions = integerVar("repetitions", 0);
    const minWidth = integerVar("min_width", 72);
    const maxWidth = integerVar("max_width", minWidth);
    const minHeight = integerVar("min_height", 32);
    const maxHeight = integerVar("max_height", minHeight);
    const file = Volume.get("source").get("grid.jpg");

    for (let i = 0; i < repetitions; i++) {
        const image = Image.decode(await file.read());
        if (maxWidth > image.width || maxHeight > image.height) {
            throw new Error(`Crop bounds exceed the ${image.width}x${image.height} source image`);
        }
        const width = randomInt(minWidth, maxWidth);
        const height = randomInt(minHeight, maxHeight);
        const x = randomInt(0, image.width - width);
        const y = randomInt(0, image.height - height);
        const annotated = Canvas.builder().setImage(image).build()
            .addModifier(new Canvas.CropModifier(x, y, width, height))
            .addRectangle(2, 2, width - 4, height - 4)
            .addRectangle(5, 5, width - 10, height - 10)
            .addText(9, 8, "Canvas")
            .commit();
        await frames.send(Message.builder().setField("frame", annotated).build());
        console.log(`Crop ${i + 1}: (${x}, ${y}), ${width}x${height}`);
    }
} finally {
    await frames.send(Message.builder().build());
}
