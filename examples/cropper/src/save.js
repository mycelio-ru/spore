const crops = Channel.get("crops");
const output = Volume.get("output");
for (let index = 1; ; index++) {
    const image = (await crops.recv()).getField("frame");
    if (image === undefined) break;

    const name = `crop-${String(index).padStart(4, "0")}.jpg`;
    await output.get(name).write(image.encode("jpeg"));
    console.log(`Saved ${name} (${image.width}x${image.height})`);
}
