const id = Instance.getVar("model");
const model = Model.get(id);
const dense = Tensor.fromTypedArray(new Float32Array([1, 2, 3]), [1, 3]);
const matrix = Tensor.fromTypedArray(new Float32Array([0, 3, 0, -2, 0, 0.5]), [3, 2]);
const column = matrix.slice([[0, 3], [1, 2]]).transpose([1, 0]);

async function check(label, input, expected) {
    const outputs = await model.run(input);
    if (Object.keys(outputs).join() !== "doubled") {
        throw new Error(id + "/" + label + ": unexpected outputs " + Object.keys(outputs));
    }
    const { doubled } = outputs;
    if (!(doubled instanceof Tensor) || doubled.dtype !== "float32" || doubled.shape.join() !== "1,3") {
        throw new Error(id + "/" + label + ": expected float32 doubled[1,3]");
    }
    const actual = doubled.toTypedArray();
    if (!expected.every((value, i) => value === actual[i])) {
        throw new Error(id + "/" + label + ": expected " + expected + ", got " + actual);
    }
    console.log(id + "/" + label + ": " + actual.join(", "));
}

await check("dense", dense, [2, 4, 6]);
await check("column", column, [6, -4, 1]);
